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
use crate::theme::{AppOptions, MidiImportTuningMode, UserTuningPreset};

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
    pub tuning_mode: MidiImportTuningMode,
    pub try_user_tunings: bool,
    pub user_tunings: Vec<UserTuningPreset>,
    pub detect_non_ringing: bool,
    pub detect_muted_strings: bool,
    pub place_stops: bool,
    pub skip_stop_within_spaces: Option<usize>,
    pub detect_atrs: bool,
}

impl Default for MidiImportSettings {
    fn default() -> Self {
        Self {
            tuning_mode: MidiImportTuningMode::Smart,
            try_user_tunings: false,
            user_tunings: Vec::new(),
            detect_non_ringing: true,
            detect_muted_strings: false,
            place_stops: true,
            skip_stop_within_spaces: None,
            detect_atrs: true,
        }
    }
}

impl MidiImportSettings {
    pub fn from_options(opts: &AppOptions) -> Self {
        Self {
            tuning_mode: opts.midi_import_tuning_mode,
            try_user_tunings: opts.midi_import_try_user_tunings,
            user_tunings: opts.user_tunings.clone(),
            detect_non_ringing: opts.midi_import_detect_non_ringing,
            detect_muted_strings: opts.midi_import_detect_muted_strings,
            place_stops: opts.midi_import_place_stops,
            skip_stop_within_spaces: if opts.midi_import_skip_close_stops {
                Some(usize::from(opts.midi_import_stop_gap_spaces.clamp(1, 3)))
            } else {
                None
            },
            detect_atrs: opts.midi_import_detect_atrs,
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
                first_prog[ch].unwrap_or(0)
            } else {
                first_prog[ch].unwrap_or(24)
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
    // Track 0 is canonical conductor track in Type 1 MIDIs; give it tie-break priority
    // over later tracks if multiple tracks emit meta Tempo at the exact same tick.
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
                                push_dedup_fx(&mut fx_map, sp, TrackEffectChange { id, value: val });
                            }
                        }
                        MidiMessage::PitchBend { bend } => {
                            let raw = i32::from(u16::from(bend.0));
                            let cents = (((raw - 8192) * 2400) / 8192).clamp(-2400, 2400) as i16;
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

    fx_map
}

fn shape_candidates_flexible(
    notes: &[i32],
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
) -> Vec<ShapeCandidate> {
    let mut ordered: Vec<i32> = notes.to_vec();
    ordered.sort_unstable();
    ordered.dedup();

    if ordered.len() > tuning.len() {
        let drop_count = ordered.len() - tuning.len();
        ordered.drain(..drop_count);
    }

    let mut pos_counts: HashMap<i32, usize> = HashMap::with_capacity(ordered.len());
    let mut options: Vec<Vec<FretPos>> = Vec::with_capacity(ordered.len());
    for &n in &ordered {
        let mut p = positions_for(n, tuning, 0, hard_max_fret);
        // Prefer frets inside [0, strict_max_fret] first when pruning/scoring
        p.sort_by_key(|fp| {
            (
                if fp.fret > strict_max_fret { 1 } else { 0 },
                (fp.fret - target_fret).abs(),
            )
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
            let over_limit_cnt = frets.iter().filter(|&&f| f > strict_max_fret).count() as f64;
            let over_limit_excess: f64 = frets
                .iter()
                .filter(|&&f| f > strict_max_fret)
                .map(|&f| (f - strict_max_fret) as f64)
                .sum();
            let target_pen: f64 = frets
                .iter()
                .map(|&f| ((f - target_fret).abs() as f64) * 0.2)
                .sum();

            let shape_cost = missing * 100_000.0
                + over_limit_cnt * 20_000.0
                + over_limit_excess * 200.0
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
    if scored.is_empty() {
        scored.push(ShapeCandidate {
            chosen: HashMap::new(),
            assigned: 0,
            center: 0.0,
            shape_cost: 0.0,
        });
    }
    scored
}

fn arrange_playable_sequence_flexible(
    groups: &[&[i32]],
    tuning: &[TuningString],
    strict_max_fret: i32,
    hard_max_fret: i32,
    target_fret: i32,
) -> Vec<ShapeCandidate> {
    if groups.is_empty() {
        return Vec::new();
    }

    let candidates: Vec<Vec<ShapeCandidate>> = groups
        .iter()
        .map(|notes| {
            shape_candidates_flexible(notes, tuning, strict_max_fret, hard_max_fret, target_fret)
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
}

struct RichNoteGroup {
    tick: u32,
    items: Vec<GroupNoteItem>,
}

struct PlacedAttack {
    sp: usize,
    ls: usize,
    end_tick: u32,
}

fn extract_track_note_spans(
    smf: &Smf<'_>,
    smf_track_idx: usize,
    midi_channel: u8,
) -> Vec<NoteSpan> {
    let mut active: [Vec<(u32, u8)>; 128] = std::array::from_fn(|_| Vec::new());
    let mut spans = Vec::new();

    if let Some(track) = smf.tracks.get(smf_track_idx) {
        let mut tick: u32 = 0;
        for ev in track {
            tick = tick.saturating_add(u32::from(ev.delta));
            if let TrackEventKind::Midi { channel, message } = ev.kind {
                if u8::from(channel) != midi_channel {
                    continue;
                }
                match message {
                    MidiMessage::NoteOn { key, vel } => {
                        let k = usize::from(u8::from(key).min(127));
                        let v = u8::from(vel);
                        if v > 0 {
                            active[k].push((tick, v));
                        } else if !active[k].is_empty() {
                            let (st, orig_v) = active[k].remove(0);
                            spans.push(NoteSpan {
                                start_tick: st,
                                end_tick: tick.max(st),
                                closed: true,
                                note: k as i32,
                                vel: orig_v,
                            });
                        }
                    }
                    MidiMessage::NoteOff { key, .. } => {
                        let k = usize::from(u8::from(key).min(127));
                        if !active[k].is_empty() {
                            let (st, orig_v) = active[k].remove(0);
                            spans.push(NoteSpan {
                                start_tick: st,
                                end_tick: tick.max(st),
                                closed: true,
                                note: k as i32,
                                vel: orig_v,
                            });
                        }
                    }
                    _ => {}
                }
            }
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

    spans.sort_by(|a, b| a.start_tick.cmp(&b.start_tick).then_with(|| a.note.cmp(&b.note)));
    spans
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

fn configure_free_form_7string(tr: &mut Track, min_note: u8, max_note: u8) {
    tr.instrument_kind = InstrumentKind::Guitar7;
    tr.string_count = 7;
    tr.highest_note = 24;

    let min_n = i32::from(min_note).clamp(0, 127);
    let max_n = i32::from(max_note).clamp(min_n, 127);
    let span = max_n - min_n;

    let open_pitches: [i32; 7] = if span <= 53 {
        // Prefer standard guitar-like intervals (P4/M3 across 7 strings) shifted so [min_n..=max_n]
        // fits inside open string ..= fret 24 without going out of bounds.
        let low_open = (max_n - 53).max(0).min(min_n).clamp(0, 98);
        const REL: [i32; 7] = [0, 5, 10, 15, 19, 24, 29];
        std::array::from_fn(|s| (low_open + REL[s]).clamp(0, 127))
    } else {
        // Wide-range track (e.g. piano/synth): spread 7 strings evenly so all notes fit <= 24 frets.
        let low_open = min_n.clamp(0, 103);
        let high_open = (max_n - 24).max(low_open + 30).min(127);
        std::array::from_fn(|s| {
            (low_open + (((high_open - low_open) * (s as i32) + 3) / 6)).clamp(0, 127)
        })
    };

    tr.tuning = [0; 8];
    for s in 0..7 {
        let base = i32::from(OPEN_STRING_TO_MIDI_NOTE[s]);
        tr.tuning[s] = (open_pitches[s] - base).clamp(-128, 127) as i8;
    }
}

fn should_use_free_form(
    info: &SmfTrackInfo,
    std_track: &Track,
    mode: MidiImportTuningMode,
) -> bool {
    if std_track.is_drum {
        return false;
    }
    match mode {
        MidiImportTuningMode::Standard => false,
        MidiImportTuningMode::AlwaysFreeForm => true,
        MidiImportTuningMode::Smart => {
            // Standard fretted instruments in MIDI: Guitars (24..=31), Basses (32..=39), Banjo (105).
            let is_plucked_prog = matches!(info.program, 24..=39 | 105);
            if !is_plucked_prog {
                return true;
            }
            let str_count = (std_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
            let mut min_open = i32::MAX;
            let mut max_open = i32::MIN;
            for s in 0..str_count {
                let o = i32::from(std_track.open_string_midi(s))
                    + i32::from(std_track.transpose_half_steps);
                min_open = min_open.min(o);
                max_open = max_open.max(o);
            }
            let highest = i32::from(std_track.highest_note).clamp(1, 24);
            let min_n = i32::from(info.min_note);
            let max_n = i32::from(info.max_note);
            min_n < min_open || max_n > max_open + highest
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
) -> (Option<(Track, TrackImportOutput)>, usize) {
    let mut tested_count = 0usize;
    let mut best: Option<((usize, u8, usize, usize, u8, String), Track, TrackImportOutput)> = None;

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
        if out.discarded_count > 0 {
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
/// honoring `tuning_mode`, `try_user_tunings`, and `detect_non_ringing`.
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
        tr.string_count = 7;
        tr.highest_note = 99;
        tr.display_midi_notes = true;
        tr.midi_channel_cfg = 9;
        return tr;
    }

    if let Ok(ppq) = smf_ppq(smf) {
        if settings.detect_non_ringing && detect_non_ringing_track(smf, info, ppq) {
            tr.dont_let_ring = true;
        }
        if should_use_free_form(info, &tr, settings.tuning_mode) {
            if settings.try_user_tunings {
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
                );
                if let Some((win_tr, _)) = best {
                    return win_tr;
                }
            }
            configure_free_form_7string(&mut tr, info.min_note, info.max_note);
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

fn detect_spaces_with_atrs(
    groups: &[RichNoteGroup],
    bar_lines: &BTreeMap<usize, BarLine>,
    plain_len: usize,
    ticks_scale: f64,
) -> (Vec<TrackSpace>, Vec<f64>) {
    let mut note_plains: Vec<f64> = Vec::with_capacity(groups.len());
    for g in groups {
        let p = ((g.tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE;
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
        let mut p = b_start;
        while p < b_end {
            if (p - b_start) % 4 == 0 && p + 4 <= b_end {
                let wn = window_notes(&note_plains, p, p + 4);
                if !wn.is_empty() && !fits_normal_grid(wn, p, 4) {
                    let chosen = if try_fit_atr_window(wn, p, 4, 3, 0.11, 2, 1) {
                        Some((4u8, 3u8))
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

    if spaces.is_empty() {
        spaces.push(TrackSpace::default());
        plain_starts.push(0.0);
    }

    (spaces, plain_starts)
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
    let spans = extract_track_note_spans(smf, info.smf_track_idx, info.midi_channel);

    // Estimate 75th-percentile normal velocity when muted-string detection is enabled.
    let normal_vel: u8 = if settings.detect_muted_strings && !target_track.is_drum {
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

    let mut groups: Vec<RichNoteGroup> = Vec::new();
    for s in spans {
        let dur = s.end_tick.saturating_sub(s.start_tick);
        let is_muted = settings.detect_muted_strings
            && !target_track.is_drum
            && s.closed
            && (dur.saturating_mul(8) <= ppq_safe
                || (dur.saturating_mul(5) <= ppq_safe
                    && u16::from(s.vel) * 100 <= u16::from(normal_vel) * 70
                    && s.vel < normal_vel));

        let item = GroupNoteItem {
            note: s.note,
            end_tick: s.end_tick,
            closed: s.closed,
            is_muted,
        };

        match groups.last_mut() {
            Some(last) if last.tick == s.start_tick => {
                if let Some(ex) = last.items.iter_mut().find(|i| i.note == item.note) {
                    if ex.is_muted && !item.is_muted {
                        *ex = item;
                    } else if !ex.closed && item.closed {
                        ex.end_tick = item.end_tick;
                        ex.closed = true;
                    }
                } else {
                    last.items.push(item);
                }
            }
            _ => {
                groups.push(RichNoteGroup {
                    tick: s.start_tick,
                    items: vec![item],
                });
            }
        }
        if groups.len() >= HARD_MAX_EVENTS {
            break;
        }
    }

    let plain_len = spaces_len.max(1);
    let ticks_scale = TBT_TICKS_PER_BEAT / (ppq_safe as f64);
    let (mut spaces, space_plain_starts) = if settings.detect_atrs {
        let (bar_lines, _) = build_bar_lines_from_smf(smf, ppq_safe, plain_len);
        detect_spaces_with_atrs(&groups, &bar_lines, plain_len, ticks_scale)
    } else {
        let s = vec![TrackSpace::default(); plain_len];
        let p: Vec<f64> = (0..plain_len).map(|i| i as f64).collect();
        (s, p)
    };
    let len = spaces.len();
    let mut status = ConversionStatus::Success;
    let mut out_of_bounds_count = 0usize;
    let mut discarded_count = 0usize;
    let mut details = Vec::new();

    let str_count = (target_track.string_count as usize).clamp(1, MAX_TBT_STRINGS);
    let strict_max = i32::from(target_track.highest_note).clamp(1, 99);
    let tuning = tuning_strings_for_track(target_track);

    if target_track.is_drum {
        for g in &groups {
            let plain_pos = ((g.tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE;
            let sp_raw = map_plain_to_space_idx(plain_pos, &space_plain_starts);
            let mut sp = sp_raw.min(len - 1);
            if spaces[sp].notes.iter().any(|&v| v != 0)
                && sp + 1 < len
                && spaces[sp + 1].notes.iter().all(|&v| v == 0)
            {
                sp += 1;
            }
            let mut keys: Vec<i32> = g.items.iter().map(|it| it.note).collect();
            keys.sort_unstable();
            keys.dedup();
            for k in keys {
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
        let placements =
            arrange_playable_sequence_flexible(&group_slices, &tuning, strict_max, 99, 0);

        let mut placed_attacks: Vec<PlacedAttack> = Vec::new();

        for (gi, g) in groups.iter().enumerate() {
            let plain_pos = ((g.tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE;
            let sp_raw = map_plain_to_space_idx(plain_pos, &space_plain_starts);
            let mut sp = sp_raw.min(len - 1);
            if spaces[sp].notes.iter().any(|&v| v != 0)
                && sp + 1 < len
                && spaces[sp + 1].notes.iter().all(|&v| v == 0)
            {
                sp += 1;
            }

            let cand = &placements[gi];
            let mut used_items = vec![false; g.items.len()];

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

                    let target_sp = if spaces[sp].notes[ls] == 0 {
                        Some(sp)
                    } else if sp + 1 < len && spaces[sp + 1].notes[ls] == 0 {
                        Some(sp + 1)
                    } else {
                        None
                    };

                    if let Some(actual_sp) = target_sp {
                        if is_muted {
                            spaces[actual_sp].notes[ls] = MUTED_STRING;
                        } else {
                            if fret > strict_max {
                                status.escalate(ConversionStatus::OutOfFretBounds);
                                out_of_bounds_count += 1;
                            }
                            spaces[actual_sp].notes[ls] = 0x80 | (fret as u8);
                            if let Some(it) = item {
                                if it.closed {
                                    placed_attacks.push(PlacedAttack {
                                        sp: actual_sp,
                                        ls,
                                        end_tick: it.end_tick,
                                    });
                                }
                            }
                        }
                    } else {
                        status.escalate(ConversionStatus::PartialDiscarded);
                        discarded_count += 1;
                    }
                }
            }

            // Handle any notes from this group not placed by DP:
            // muted hits can still go on an unused string, whereas unplaced pitched notes are discarded.
            for (idx, it) in g.items.iter().enumerate() {
                if used_items[idx] {
                    continue;
                }
                if it.is_muted {
                    if let Some(free_ls) = (0..str_count).find(|&s| spaces[sp].notes[s] == 0) {
                        spaces[sp].notes[free_ls] = MUTED_STRING;
                        continue;
                    }
                }
                status.escalate(ConversionStatus::PartialDiscarded);
                discarded_count += 1;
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
                let off_plain = ((att.end_tick as f64) * ticks_scale) / TBT_TICKS_PER_SPACE;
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
            info.name,
            target_track.instrument_kind.label(),
            out_of_bounds_count,
            strict_max
        ));
    }
    if discarded_count > 0 {
        details.push(format!(
            "{} ({}): {} note(s) could not be mapped cleanly and had to be discarded.",
            info.name,
            target_track.instrument_kind.label(),
            discarded_count
        ));
    }

    let keep_dont_ring = settings.detect_non_ringing && target_track.dont_let_ring;
    let track_effects = extract_smf_track_fx(
        smf,
        info.smf_track_idx,
        info.midi_channel,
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
    );

    TrackImportOutput {
        status,
        spaces,
        track_effects,
        out_of_bounds_count,
        discarded_count,
        details,
    }
}

/// Converts a complete Standard MIDI File into a brand new Rabit `Song`
/// (up to `MAX_RABIT_TRACKS` = 16 tracks).
pub fn convert_smf_to_song(
    smf: &Smf<'_>,
    source_name: &str,
    settings: &MidiImportSettings,
) -> Result<SongImportOutput, String> {
    let ppq = smf_ppq(smf)?;
    let mut infos = inspect_smf_tracks(smf);
    if infos.is_empty() {
        return Err("This MIDI file contains no note events to import.".to_string());
    }

    let mut status = ConversionStatus::Success;
    let mut out_of_bounds_count = 0usize;
    let mut discarded_count = 0usize;
    let mut details = Vec::new();

    if infos.len() > MAX_RABIT_TRACKS {
        let skipped = infos.len() - MAX_RABIT_TRACKS;
        infos.truncate(MAX_RABIT_TRACKS);
        status.escalate(ConversionStatus::PartialDiscarded);
        discarded_count += skipped;
        details.push(format!(
            "MIDI contains more than {MAX_RABIT_TRACKS} active tracks; skipped the last {skipped} track(s)."
        ));
    }

    let info_refs: Vec<&SmfTrackInfo> = infos.iter().collect();
    let min_spaces = smf_required_plain_spaces_for_tracks(smf, ppq, &info_refs);
    let (bar_lines, plain_space_count) = build_bar_lines_from_smf(smf, ppq, min_spaces);
    let initial_tempo = smf_initial_tempo(smf);

    let mut tracks = Vec::with_capacity(infos.len());
    for (idx, info) in infos.iter().enumerate() {
        let mut tr = Track::new(info.suggested_kind, plain_space_count, (idx as u64) + 1);
        tr.clean_program = info.program & 0x7F;
        tr.muted_program = tr.clean_program;

        if settings.detect_non_ringing && !tr.is_drum && detect_non_ringing_track(smf, info, ppq) {
            tr.dont_let_ring = true;
        }

        let mut precomputed: Option<TrackImportOutput> = None;
        if tr.is_drum {
            // New-song MIDI imports with percussion default to a 7-string drum track.
            tr.string_count = 7;
        } else if should_use_free_form(info, &tr, settings.tuning_mode) {
            let mut used_user_tuning = false;
            if settings.try_user_tunings {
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
                );
                if let Some((win_tr, win_out)) = best {
                    tr = win_tr;
                    precomputed = Some(win_out);
                    used_user_tuning = true;
                } else if tested_count > 0 {
                    details.push(format!(
                        "{}: none of your {tested_count} saved custom tuning(s) could fit without dropping notes, so Free-Form 7-string tuning was used.",
                        info.name
                    ));
                }
            }
            if !used_user_tuning {
                configure_free_form_7string(&mut tr, info.min_note, info.max_note);
            }
        }

        let converted = precomputed.unwrap_or_else(|| {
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
        });
        status.escalate(converted.status);
        out_of_bounds_count += converted.out_of_bounds_count;
        discarded_count += converted.discarded_count;
        details.extend(converted.details);
        tr.spaces = converted.spaces;
        tr.track_effects = converted.track_effects;
        tracks.push(tr);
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