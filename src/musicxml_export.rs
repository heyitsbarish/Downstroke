use crate::model::{
    track_fx, track_instrument_name, Song, Track, MUTED_STRING, STOPPED_STRING,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicXmlTrackMode {
    Tab,
    StandardNotation,
    Percussion,
}

impl MusicXmlTrackMode {
    pub const ALL: [Self; 3] = [Self::Tab, Self::StandardNotation, Self::Percussion];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tab => "TAB",
            Self::StandardNotation => "Standard Notation",
            Self::Percussion => "Percussion",
        }
    }
}

/// Suggests a default MusicXML staff representation from a track's initial instrument
/// and MIDI channel assignment.
pub fn suggest_track_mode(tr: &Track, is_ch10: bool) -> MusicXmlTrackMode {
    if tr.is_drum || is_ch10 {
        return MusicXmlTrackMode::Percussion;
    }
    // General MIDI fretted/plucked string programs that naturally map to tablature:
    // 24..=31 Guitars, 32..=39 Basses, 104..=107 Sitar/Banjo/Shamisen/Koto.
    match tr.clean_program {
        24..=39 | 104..=107 => MusicXmlTrackMode::Tab,
        _ => MusicXmlTrackMode::StandardNotation,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicXmlClef {
    Auto,
    Treble,
    Treble8vb,
    Treble8va,
    Alto,
    Tenor,
    Bass,
    Bass8vb,
}

impl MusicXmlClef {
    pub const ALL: [Self; 8] = [
        Self::Auto,
        Self::Treble,
        Self::Treble8vb,
        Self::Treble8va,
        Self::Alto,
        Self::Tenor,
        Self::Bass,
        Self::Bass8vb,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Treble => "Treble",
            Self::Treble8vb => "Treble 8vb",
            Self::Treble8va => "Treble 8va",
            Self::Alto => "Alto",
            Self::Tenor => "Tenor",
            Self::Bass => "Bass",
            Self::Bass8vb => "Bass 8vb",
        }
    }

    /// Returns `(sign, line, clef_octave_change)`.
    pub fn xml_spec(self) -> (&'static str, u8, i8) {
        match self {
            Self::Auto | Self::Treble => ("G", 2, 0),
            Self::Treble8vb => ("G", 2, -1),
            Self::Treble8va => ("G", 2, 1),
            Self::Alto => ("C", 3, 0),
            Self::Tenor => ("C", 4, 0),
            Self::Bass => ("F", 4, 0),
            Self::Bass8vb => ("F", 4, -1),
        }
    }
}

/// Suggests a standard-notation clef from a track's sounding pitch average
/// (with `octave_shift` applied), falling back to the GM program when empty.
pub fn suggest_standard_clef(tr: &Track, octave_shift: i8) -> MusicXmlClef {
    let str_limit = (tr.string_count as usize).clamp(1, 8);
    let capo_shift = tr.capo.unwrap_or(0) as i16;
    let oct_shift = (octave_shift.clamp(-2, 2) as i16) * 12;
    let mut base_midi = [0i16; 8];
    for s in 0..str_limit {
        base_midi[s] = tr.open_string_midi(s) + tr.transpose_half_steps as i16;
    }

    let mut sum: i64 = 0;
    let mut count: i64 = 0;
    for sp in &tr.spaces {
        for s in 0..str_limit {
            let val = sp.notes[s];
            if val >= 0x80 {
                let fret = (val - 0x80) as i16;
                let pitch = (base_midi[s] + capo_shift + fret + oct_shift).clamp(0, 127) as i64;
                sum += pitch;
                count += 1;
            }
        }
    }
    if count > 0 {
        let avg = sum as f64 / count as f64;
        if avg < 38.0 {
            MusicXmlClef::Bass8vb
        } else if avg < 52.0 {
            MusicXmlClef::Bass
        } else if avg < 62.0 {
            MusicXmlClef::Treble8vb
        } else if avg <= 86.0 {
            MusicXmlClef::Treble
        } else {
            MusicXmlClef::Treble8va
        }
    } else if matches!(tr.clean_program, 32..=39 | 42..=43 | 57 | 58 | 70) {
        MusicXmlClef::Bass
    } else if tr.clean_program == 41 {
        MusicXmlClef::Alto
    } else if matches!(tr.clean_program, 24..=31) && octave_shift <= 0 {
        MusicXmlClef::Treble8vb
    } else {
        MusicXmlClef::Treble
    }
}

#[derive(Clone, Debug)]
pub struct MusicXmlExportOptions {
    pub include_muted_strings: bool,
    pub include_repeats: bool,
    /// Optional per-track notation mode indexed by song track index.
    /// Falls back to `suggest_track_mode(tr, is_ch10)` when empty or out of bounds.
    pub track_modes: Vec<MusicXmlTrackMode>,
    /// Optional per-track clef choice for `StandardNotation` tracks.
    /// Defaults to `MusicXmlClef::Auto` when empty or out of bounds.
    pub track_clefs: Vec<MusicXmlClef>,
    /// Optional per-track octave shift (`-2..=2`) applied to `StandardNotation` tracks.
    /// Defaults to `0` when empty or out of bounds.
    pub track_octave_shifts: Vec<i8>,
}

impl Default for MusicXmlExportOptions {
    fn default() -> Self {
        Self {
            include_muted_strings: true,
            include_repeats: true,
            track_modes: Vec::new(),
            track_clefs: Vec::new(),
            track_octave_shifts: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SoundingNote {
    pitch_midi: u8,
    fret: u8,
    is_muted: bool,
    effect: u8,
    velocity: u8,
    started_in_slice: bool,
}

#[derive(Clone, Copy, Debug)]
struct DurationChunk {
    ticks: i64,
    note_type: &'static str,
    dots: u8,
    tuplet: Option<(u8, u8)>, // (actual_notes, normal_notes), e.g. (3, 2)
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn lcm_i128(a: i128, b: i128) -> i128 {
    if a == 0 || b == 0 {
        return 0;
    }
    let g = gcd_i128(a, b);
    (a / g).saturating_mul(b)
}

/// Computes integer ticks per quarter note so normal 16th-note plain spaces and
/// ATR subdivisions convert cleanly into exact integer MusicXML `<duration>` values.
fn compute_divisions(song: &Song, track_indices: &[usize]) -> i64 {
    // 1 plain space = 1/16 note = 1/4 quarter note.
    // An ATR space with factor (den / num) has duration (den / (4 * num)) quarter notes.
    // Starting from 48 handles 16ths (12), 32nds (6), triplets (16/8/4), and 64ths (3).
    let mut div: i128 = 48;
    for &ti in track_indices {
        let Some(tr) = song.tracks.get(ti) else {
            continue;
        };
        for sp in &tr.spaces {
            if let Some(atr) = sp.atr {
                if !atr.is_normal() && atr.num > 0 {
                    let denom = 4_i128 * (atr.num as i128);
                    let next = lcm_i128(div, denom);
                    if next > 0 && next <= 15_360 {
                        div = next;
                    }
                }
            }
        }
    }
    div.clamp(4, 15_360) as i64
}

fn infer_time_signature(bar_plain_len: usize) -> (usize, usize) {
    match bar_plain_len {
        16 => (4, 4),
        12 => (3, 4),
        8 => (2, 4),
        20 => (5, 4),
        24 => (6, 4),
        28 => (7, 4),
        6 => (3, 8),
        10 => (5, 8),
        14 => (7, 8),
        18 => (9, 8),
        n if n > 0 && n % 4 == 0 => (n / 4, 4),
        n if n > 0 && n % 2 == 0 => (n / 2, 8),
        n => (n.max(1), 16),
    }
}

fn midi_to_step_alter_octave(midi: u8) -> (&'static str, i8, i32) {
    const TABLE: [(&str, i8); 12] = [
        ("C", 0),
        ("C", 1),
        ("D", 0),
        ("D", 1),
        ("E", 0),
        ("F", 0),
        ("F", 1),
        ("G", 0),
        ("G", 1),
        ("A", 0),
        ("A", 1),
        ("B", 0),
    ];
    let pc = (midi % 12) as usize;
    let octave = (midi as i32 / 12) - 1;
    let (step, alter) = TABLE[pc];
    (step, alter, octave)
}

fn drum_display_pos(midi: u8) -> (&'static str, i32, bool) {
    match midi {
        35 | 36 => ("F", 4, false), // Kick
        37 => ("C", 5, true),       // Side stick
        38 | 40 => ("C", 5, false), // Snare
        39 => ("E", 5, false),      // Hand clap
        41 | 43 => ("A", 4, false), // Low floor tom
        42 | 44 => ("G", 5, true),  // Closed / pedal hi-hat
        45 | 47 => ("D", 5, false), // Low / mid tom
        46 => ("G", 5, true),       // Open hi-hat
        48 | 50 => ("E", 5, false), // Hi-mid / high tom
        49 | 57 => ("A", 5, true),  // Crash
        51 | 53 | 59 => ("F", 5, true), // Ride
        52 | 55 => ("C", 6, true),  // China / splash
        _ => ("C", 5, false),
    }
}

fn standard_duration_chunks(total_ticks: i64, divisions: i64) -> Vec<DurationChunk> {
    const STANDARD: [(f64, &str, u8); 13] = [
        (4.0, "whole", 0),
        (3.0, "half", 1),
        (2.0, "half", 0),
        (1.5, "quarter", 1),
        (1.0, "quarter", 0),
        (0.75, "eighth", 1),
        (0.5, "eighth", 0),
        (0.375, "16th", 1),
        (0.25, "16th", 0),
        (0.1875, "32nd", 1),
        (0.125, "32nd", 0),
        (0.0625, "64th", 0),
        (0.03125, "128th", 0),
    ];
    const TRIPLETS: [(f64, &str); 6] = [
        (4.0 * 2.0 / 3.0, "whole"),
        (2.0 * 2.0 / 3.0, "half"),
        (1.0 * 2.0 / 3.0, "quarter"),
        (0.5 * 2.0 / 3.0, "eighth"),
        (0.25 * 2.0 / 3.0, "16th"),
        (0.125 * 2.0 / 3.0, "32nd"),
    ];

    let exact_match = |target: i64| -> Option<DurationChunk> {
        for &(mult, name, dots) in &STANDARD {
            let exact = mult * divisions as f64;
            let d = exact.round() as i64;
            if d == target && d > 0 && (exact - d as f64).abs() < 1e-6 {
                return Some(DurationChunk {
                    ticks: d,
                    note_type: name,
                    dots,
                    tuplet: None,
                });
            }
        }
        for &(mult, name) in &TRIPLETS {
            let exact = mult * divisions as f64;
            let d = exact.round() as i64;
            if d == target && d > 0 && (exact - d as f64).abs() < 1e-6 {
                return Some(DurationChunk {
                    ticks: d,
                    note_type: name,
                    dots: 0,
                    tuplet: Some((3, 2)),
                });
            }
        }
        None
    };

    let mut rem = total_ticks.max(0);
    let mut out = Vec::new();
    let mut guard = 0usize;
    while rem > 0 && guard < 16 {
        guard += 1;
        if let Some(chunk) = exact_match(rem) {
            out.push(chunk);
            break;
        }
        let mut matched = None;
        for &(mult, name, dots) in &STANDARD {
            let exact = mult * divisions as f64;
            let d = exact.round() as i64;
            if d > 0 && d <= rem && (exact - d as f64).abs() < 1e-6 {
                matched = Some(DurationChunk {
                    ticks: d,
                    note_type: name,
                    dots,
                    tuplet: None,
                });
                break;
            }
        }
        if matched.is_none() {
            for &(mult, name) in &TRIPLETS {
                let exact = mult * divisions as f64;
                let d = exact.round() as i64;
                if d > 0 && d <= rem && (exact - d as f64).abs() < 1e-6 {
                    matched = Some(DurationChunk {
                        ticks: d,
                        note_type: name,
                        dots: 0,
                        tuplet: Some((3, 2)),
                    });
                    break;
                }
            }
        }
        if let Some(chunk) = matched {
            out.push(chunk);
            rem -= chunk.ticks;
        } else {
            out.push(DurationChunk {
                ticks: rem,
                note_type: nearest_note_type(rem, divisions),
                dots: 0,
                tuplet: None,
            });
            break;
        }
    }
    if out.is_empty() && total_ticks > 0 {
        out.push(DurationChunk {
            ticks: total_ticks,
            note_type: nearest_note_type(total_ticks, divisions),
            dots: 0,
            tuplet: None,
        });
    }
    out
}

fn nearest_note_type(ticks: i64, divisions: i64) -> &'static str {
    let q = ticks as f64 / divisions.max(1) as f64;
    if q >= 3.0 {
        "whole"
    } else if q >= 1.5 {
        "half"
    } else if q >= 0.75 {
        "quarter"
    } else if q >= 0.375 {
        "eighth"
    } else if q >= 0.1875 {
        "16th"
    } else if q >= 0.09375 {
        "32nd"
    } else {
        "64th"
    }
}

struct TrackColEvent {
    tick_in_bar: i64,
    sp_idx: usize,
    velocity: u8,
}

/// Maps only spaces that contain note/stop/mute events into their measure buckets,
/// carrying forward any track volume automation encountered between events.
fn map_track_events_to_bars(
    tr: &Track,
    str_limit: usize,
    bar_starts: &[usize],
    total_plain: usize,
    divisions: i64,
) -> (Vec<i64>, Vec<Vec<TrackColEvent>>) {
    let bar_count = bar_starts.len();
    let ticks_per_plain = divisions as f64 / 4.0;
    let bar_ticks: Vec<i64> = (0..bar_count)
        .map(|bi| {
            let s = bar_starts[bi];
            let e = bar_starts.get(bi + 1).copied().unwrap_or(total_plain);
            (((e.saturating_sub(s)) as f64) * ticks_per_plain).round() as i64
        })
        .collect();

    let mut bar_events: Vec<Vec<TrackColEvent>> = (0..bar_count).map(|_| Vec::new()).collect();
    if bar_count == 0 {
        return (bar_ticks, bar_events);
    }

    let mut acc_plain = 0.0_f64;
    let mut bi = 0usize;
    let mut cur_vel = tr.volume.min(127);

    for (sp_idx, sp) in tr.spaces.iter().enumerate() {
        if let Some(effs) = tr.track_effects.get(&sp_idx) {
            for e in effs {
                if e.id == track_fx::VOLUME {
                    cur_vel = (e.value & 0x7F) as u8;
                }
            }
        }

        let has_note_ev = sp.notes[..str_limit].iter().any(|&v| v != 0);
        if has_note_ev {
            while bi + 1 < bar_count && acc_plain + 1e-6 >= bar_starts[bi + 1] as f64 {
                bi += 1;
            }
            let mut b_start = bar_starts[bi] as f64;
            let mut max_t = bar_ticks[bi];
            let mut raw_tick = ((acc_plain - b_start) * ticks_per_plain).round() as i64;
            if raw_tick >= max_t && bi + 1 < bar_count {
                bi += 1;
                b_start = bar_starts[bi] as f64;
                max_t = bar_ticks[bi];
                raw_tick = ((acc_plain - b_start) * ticks_per_plain).round() as i64;
            }
            if raw_tick >= 0 && raw_tick < max_t {
                bar_events[bi].push(TrackColEvent {
                    tick_in_bar: raw_tick,
                    sp_idx,
                    velocity: cur_vel,
                });
            }
        }

        acc_plain += sp.atr.map_or(1.0, |a| a.factor());
    }

    (bar_ticks, bar_events)
}

fn write_pitch_or_unpitched(
    xml: &mut String,
    mode: MusicXmlTrackMode,
    midi: u8,
    indent: &str,
    bar_accidentals: &mut BTreeMap<(&'static str, i32), i8>,
) -> (bool, Option<&'static str>) {
    if mode == MusicXmlTrackMode::Percussion {
        let (step, oct, is_x_head) = drum_display_pos(midi);
        let _ = writeln!(xml, "{indent}<unpitched>");
        let _ = writeln!(xml, "{indent}  <display-step>{step}</display-step>");
        let _ = writeln!(xml, "{indent}  <display-octave>{oct}</display-octave>");
        let _ = writeln!(xml, "{indent}</unpitched>");
        (is_x_head, None)
    } else {
        let (step, alter, octave) = midi_to_step_alter_octave(midi);
        let _ = writeln!(xml, "{indent}<pitch>");
        let _ = writeln!(xml, "{indent}  <step>{step}</step>");
        if alter != 0 {
            let _ = writeln!(xml, "{indent}  <alter>{alter}</alter>");
        }
        let _ = writeln!(xml, "{indent}  <octave>{octave}</octave>");
        let _ = writeln!(xml, "{indent}</pitch>");
        let accidental = if mode == MusicXmlTrackMode::StandardNotation {
            let prev = bar_accidentals.get(&(step, octave)).copied().unwrap_or(0);
            if alter != prev {
                bar_accidentals.insert((step, octave), alter);
                match alter {
                    1 => Some("sharp"),
                    -1 => Some("flat"),
                    0 => Some("natural"),
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        (false, accidental)
    }
}

fn write_note_notations(
    xml: &mut String,
    tr: &Track,
    mode: MusicXmlTrackMode,
    logical_s: usize,
    note: SoundingNote,
    tie_stop: bool,
    tie_start: bool,
    is_first_chunk: bool,
) {
    let has_string_fret = mode == MusicXmlTrackMode::Tab;
    let has_tab_tech = mode != MusicXmlTrackMode::Percussion
        && is_first_chunk
        && matches!(note.effect, 0x68 | 0x70 | 0x62 | 0x5E | 0x72 | 0x3C | 0x74);
    let has_tech = has_string_fret || has_tab_tech;
    let has_orn = mode != MusicXmlTrackMode::Percussion
        && is_first_chunk
        && matches!(note.effect, 0x2F | 0x5C | 0x7E | 0x7B);
    if !tie_start && !tie_stop && !has_tech && !has_orn {
        return;
    }

    let _ = writeln!(xml, "        <notations>");
    if tie_stop {
        let _ = writeln!(xml, "          <tied type=\"stop\"/>");
    }
    if tie_start {
        let _ = writeln!(xml, "          <tied type=\"start\"/>");
    }
    if has_tech {
        let _ = writeln!(xml, "          <technical>");
        if has_string_fret {
            // MusicXML <technical><string>: 1 = highest-pitched string, N = lowest-pitched string
            let mxml_string = (tr.string_count as usize).saturating_sub(logical_s).max(1);
            let _ = writeln!(xml, "            <string>{mxml_string}</string>");
            let _ = writeln!(xml, "            <fret>{}</fret>", note.fret);
        }
        if has_tab_tech {
            match note.effect {
                0x68 => {
                    let _ = writeln!(xml, "            <hammer-on type=\"start\">H</hammer-on>");
                }
                0x70 => {
                    let _ = writeln!(xml, "            <pull-off type=\"start\">P</pull-off>");
                }
                0x62 | 0x5E => {
                    let _ = writeln!(xml, "            <bend>");
                    let _ = writeln!(xml, "              <bend-alter>2</bend-alter>");
                    let _ = writeln!(xml, "            </bend>");
                }
                0x72 => {
                    let _ = writeln!(xml, "            <bend>");
                    let _ = writeln!(xml, "              <bend-alter>-2</bend-alter>");
                    let _ = writeln!(xml, "              <release/>");
                    let _ = writeln!(xml, "            </bend>");
                }
                0x3C => {
                    let _ = writeln!(xml, "            <harmonic><natural/></harmonic>");
                }
                0x74 => {
                    let _ = writeln!(xml, "            <tap>T</tap>");
                }
                _ => {}
            }
        }
        let _ = writeln!(xml, "          </technical>");
    }
    if has_orn {
        let _ = writeln!(xml, "          <ornaments>");
        match note.effect {
            0x2F | 0x5C => {
                let _ = writeln!(xml, "            <slide type=\"start\"/>");
            }
            0x7E => {
                let _ = writeln!(xml, "            <wavy-line type=\"start\"/>");
            }
            0x7B => {
                let _ = writeln!(xml, "            <tremolo type=\"single\">3</tremolo>");
            }
            _ => {}
        }
        let _ = writeln!(xml, "          </ornaments>");
    }
    let _ = writeln!(xml, "        </notations>");
}

fn write_whole_measure_rest(xml: &mut String, measure_ticks: i64) {
    let _ = writeln!(xml, "      <note>");
    let _ = writeln!(xml, "        <rest measure=\"yes\"/>");
    let _ = writeln!(xml, "        <duration>{measure_ticks}</duration>");
    let _ = writeln!(xml, "        <voice>1</voice>");
    let _ = writeln!(xml, "      </note>");
}

fn write_rest_chunks(xml: &mut String, dur_ticks: i64, divisions: i64) {
    for chunk in standard_duration_chunks(dur_ticks, divisions) {
        let _ = writeln!(xml, "      <note>");
        let _ = writeln!(xml, "        <rest/>");
        let _ = writeln!(xml, "        <duration>{}</duration>", chunk.ticks);
        let _ = writeln!(xml, "        <voice>1</voice>");
        let _ = writeln!(xml, "        <type>{}</type>", chunk.note_type);
        for _ in 0..chunk.dots {
            let _ = writeln!(xml, "        <dot/>");
        }
        if let Some((actual, normal)) = chunk.tuplet {
            let _ = writeln!(xml, "        <time-modification>");
            let _ = writeln!(xml, "          <actual-notes>{actual}</actual-notes>");
            let _ = writeln!(xml, "          <normal-notes>{normal}</normal-notes>");
            let _ = writeln!(xml, "        </time-modification>");
        }
        let _ = writeln!(xml, "      </note>");
    }
}

fn write_chord_slice(
    xml: &mut String,
    tr: &Track,
    mode: MusicXmlTrackMode,
    active_notes: &[(usize, SoundingNote, bool)],
    slice_dur: i64,
    divisions: i64,
    bar_accidentals: &mut BTreeMap<(&'static str, i32), i8>,
) {
    let chunks = standard_duration_chunks(slice_dur, divisions);
    let chunk_count = chunks.len();
    for (ci, chunk) in chunks.into_iter().enumerate() {
        let is_first_chunk = ci == 0;
        let is_last_chunk = ci + 1 == chunk_count;
        for (ni, &(logical_s, note, continues_after)) in active_notes.iter().enumerate() {
            let tie_stop = if is_first_chunk {
                !note.started_in_slice
            } else {
                true
            };
            let tie_start = if is_last_chunk {
                continues_after && !note.is_muted
            } else {
                !note.is_muted
            };
            let dyn_pct = ((note.velocity as f64 / 90.0) * 100.0).clamp(1.0, 140.0);
            let _ = writeln!(xml, "      <note dynamics=\"{dyn_pct:.1}\">");
            if ni > 0 {
                let _ = writeln!(xml, "        <chord/>");
            }
            let (drum_x, accidental) =
                write_pitch_or_unpitched(xml, mode, note.pitch_midi, "        ", bar_accidentals);
            let _ = writeln!(xml, "        <duration>{}</duration>", chunk.ticks);
            if tie_stop {
                let _ = writeln!(xml, "        <tie type=\"stop\"/>");
            }
            if tie_start {
                let _ = writeln!(xml, "        <tie type=\"start\"/>");
            }
            let _ = writeln!(xml, "        <voice>1</voice>");
            let _ = writeln!(xml, "        <type>{}</type>", chunk.note_type);
            for _ in 0..chunk.dots {
                let _ = writeln!(xml, "        <dot/>");
            }
            // Suppress redundant accidental markers on tied continuations.
            if !tie_stop {
                if let Some(acc) = accidental {
                    let _ = writeln!(xml, "        <accidental>{acc}</accidental>");
                }
            }
            if let Some((actual, normal)) = chunk.tuplet {
                let _ = writeln!(xml, "        <time-modification>");
                let _ = writeln!(xml, "          <actual-notes>{actual}</actual-notes>");
                let _ = writeln!(xml, "          <normal-notes>{normal}</normal-notes>");
                let _ = writeln!(xml, "        </time-modification>");
            }
            if note.is_muted || drum_x {
                let _ = writeln!(xml, "        <notehead>x</notehead>");
            }
            write_note_notations(
                xml,
                tr,
                mode,
                logical_s,
                note,
                tie_stop,
                tie_start,
                is_first_chunk,
            );
            let _ = writeln!(xml, "      </note>");
        }
    }
}

struct MeasureSlice {
    dur: i64,
    notes: Vec<(usize, SoundingNote, bool)>,
}

fn can_merge_with_prev(prev: &MeasureSlice, next_notes: &[(usize, SoundingNote, bool)]) -> bool {
    if prev.notes.is_empty() && next_notes.is_empty() {
        return true;
    }
    if prev.notes.len() != next_notes.len() {
        return false;
    }
    prev.notes.iter().zip(next_notes.iter()).all(|(a, b)| {
        a.0 == b.0
            && !a.1.is_muted
            && !b.1.is_muted
            && !b.1.started_in_slice
            && a.1.pitch_midi == b.1.pitch_midi
            && a.1.fret == b.1.fret
    })
}

pub fn export_musicxml_string(
    song: &Song,
    track_indices: &[usize],
    opts: MusicXmlExportOptions,
) -> String {
    let mut xml = String::with_capacity(8192);
    let _ = writeln!(xml, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        xml,
        "<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">"
    );
    let _ = writeln!(xml, "<score-partwise version=\"4.0\">");

    // Work & identification metadata
    let title = song.metadata.title.trim();
    if !title.is_empty() {
        let _ = writeln!(xml, "  <work>");
        let _ = writeln!(xml, "    <work-title>{}</work-title>", xml_escape(title));
        let _ = writeln!(xml, "  </work>");
    }
    let album = song.metadata.album.trim();
    if !album.is_empty() {
        let _ = writeln!(
            xml,
            "  <movement-title>{}</movement-title>",
            xml_escape(album)
        );
    }

    let artist = song.metadata.artist.trim();
    let transcriber = song.metadata.transcribed_by.trim();
    let copyright = song.metadata.ext_meta.copyright.trim();
    let comment = song.metadata.comment.trim();
    let _ = writeln!(xml, "  <identification>");
    if !artist.is_empty() {
        let _ = writeln!(
            xml,
            "    <creator type=\"composer\">{}</creator>",
            xml_escape(artist)
        );
    }
    if !transcriber.is_empty() {
        let _ = writeln!(
            xml,
            "    <creator type=\"arranger\">{}</creator>",
            xml_escape(transcriber)
        );
    }
    if !copyright.is_empty() {
        let _ = writeln!(xml, "    <rights>{}</rights>", xml_escape(copyright));
    }
    let _ = writeln!(xml, "    <encoding>");
    let _ = writeln!(
        xml,
        "      <software>Downstroke {}</software>",
        include_str!("../macos/VERSION").trim()
    );
    if !comment.is_empty() {
        let _ = writeln!(
            xml,
            "      <encoding-description>{}</encoding-description>",
            xml_escape(comment)
        );
    }
    let _ = writeln!(xml, "    </encoding>");
    let _ = writeln!(xml, "  </identification>");

    let channel_map = song.compute_midi_channel_map();
    let valid_tracks: Vec<usize> = track_indices
        .iter()
        .copied()
        .filter(|&ti| ti < song.tracks.len())
        .collect();
    let divisions = compute_divisions(song, &valid_tracks);

    let mode_for_track = |ti: usize| -> MusicXmlTrackMode {
        if let Some(&m) = opts.track_modes.get(ti) {
            m
        } else {
            let tr = &song.tracks[ti];
            let is_ch10 = channel_map.get(ti).copied() == Some(9);
            suggest_track_mode(tr, is_ch10)
        }
    };

    let mut bar_starts = song.sorted_bar_starts();
    if bar_starts.is_empty() {
        bar_starts.push(0);
    } else if bar_starts[0] != 0 {
        bar_starts.insert(0, 0);
    }
    let total_plain = song.plain_space_count.max(1);
    let bar_count = bar_starts.len();

    // Part list
    let _ = writeln!(xml, "  <part-list>");
    for (p_idx, &ti) in valid_tracks.iter().enumerate() {
        let tr = &song.tracks[ti];
        let is_ch10 = channel_map.get(ti).copied() == Some(9);
        let mode = mode_for_track(ti);
        let pid = format!("P{}", p_idx + 1);
        let iid = format!("{pid}-I1");
        let part_name = tr
            .ext_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| track_instrument_name(tr, is_ch10));
        let part_abbr = tr
            .ext_subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let midi_ch = channel_map.get(ti).copied().unwrap_or(0) as usize + 1;
        let midi_vol_pct = ((tr.initial_cc7.unwrap_or(tr.volume).min(127) as f64) / 127.0) * 100.0;
        let midi_pan = (((tr.pan.min(127) as f64) - 64.0) / 64.0) * 90.0;

        let _ = writeln!(xml, "    <score-part id=\"{pid}\">");
        let _ = writeln!(
            xml,
            "      <part-name>{}</part-name>",
            xml_escape(part_name)
        );
        if let Some(abbr) = part_abbr {
            let _ = writeln!(
                xml,
                "      <part-abbreviation>{}</part-abbreviation>",
                xml_escape(abbr)
            );
        }
        let _ = writeln!(xml, "      <score-instrument id=\"{iid}\">");
        let _ = writeln!(
            xml,
            "        <instrument-name>{}</instrument-name>",
            xml_escape(track_instrument_name(tr, is_ch10))
        );
        let _ = writeln!(xml, "      </score-instrument>");
        let _ = writeln!(xml, "      <midi-instrument id=\"{iid}\">");
        let _ = writeln!(xml, "        <midi-channel>{midi_ch}</midi-channel>");
        if mode != MusicXmlTrackMode::Percussion && !tr.is_drum {
            let _ = writeln!(
                xml,
                "        <midi-program>{}</midi-program>",
                (tr.clean_program & 0x7F) as usize + 1
            );
            if tr.midi_bank != 0 {
                let _ = writeln!(
                    xml,
                    "        <midi-bank>{}</midi-bank>",
                    (tr.midi_bank & 0x7F) as usize + 1
                );
            }
        }
        let _ = writeln!(xml, "        <volume>{midi_vol_pct:.2}</volume>");
        let _ = writeln!(xml, "        <pan>{midi_pan:.2}</pan>");
        let _ = writeln!(xml, "      </midi-instrument>");
        let _ = writeln!(xml, "    </score-part>");
    }
    let _ = writeln!(xml, "  </part-list>");

    // Collect song-wide tempo changes by plain space
    let mut tempo_by_plain: BTreeMap<usize, u16> = BTreeMap::new();
    for tr in &song.tracks {
        let mut acc = 0.0_f64;
        for (sp_idx, sp) in tr.spaces.iter().enumerate() {
            if let Some(effs) = tr.track_effects.get(&sp_idx) {
                for e in effs {
                    if e.id == track_fx::TEMPO && e.value > 0 {
                        tempo_by_plain.insert((acc + 1e-6).floor() as usize, e.value);
                    }
                }
            }
            acc += sp.atr.map_or(1.0, |a| a.factor());
        }
    }

    // Parts
    for (p_idx, &ti) in valid_tracks.iter().enumerate() {
        let tr = &song.tracks[ti];
        let mode = mode_for_track(ti);
        let pid = format!("P{}", p_idx + 1);
        let str_limit = (tr.string_count as usize).clamp(1, 8);
        let capo_shift = tr.capo.unwrap_or(0) as i16;
        let mut base_midi = [0i16; 8];
        for s in 0..str_limit {
            base_midi[s] = tr.open_string_midi(s) + tr.transpose_half_steps as i16;
        }
        let octave_shift = if mode == MusicXmlTrackMode::StandardNotation {
            opts.track_octave_shifts
                .get(ti)
                .copied()
                .unwrap_or(0)
                .clamp(-2, 2)
        } else {
            0
        };
        let oct_shift_semitones = (octave_shift as i16) * 12;
        let requested_clef = opts
            .track_clefs
            .get(ti)
            .copied()
            .unwrap_or(MusicXmlClef::Auto);
        let resolved_clef = if requested_clef == MusicXmlClef::Auto {
            suggest_standard_clef(tr, octave_shift)
        } else {
            requested_clef
        };
        let std_clef = resolved_clef.xml_spec();

        let (bar_ticks, bar_events) =
            map_track_events_to_bars(tr, str_limit, &bar_starts, total_plain, divisions);

        let _ = writeln!(xml, "  <part id=\"{pid}\">");
        let mut prev_ts: Option<(usize, usize)> = None;
        let mut sounding: [Option<SoundingNote>; 8] = [None; 8];

        for bi in 0..bar_count {
            let b_start = bar_starts[bi];
            let b_end = bar_starts.get(bi + 1).copied().unwrap_or(total_plain);
            let b_len_plain = b_end.saturating_sub(b_start).max(1);
            let ts = infer_time_signature(b_len_plain);
            let measure_ticks = bar_ticks[bi].max(1);
            let start_bl = song.bar_lines.get(&b_start).copied().unwrap_or_default();
            let end_bl = song.bar_lines.get(&b_end).copied().unwrap_or_default();

            let _ = writeln!(xml, "    <measure number=\"{}\">", bi + 1);

            // Left barline (repeat open / double bar)
            if bi > 0 || (opts.include_repeats && start_bl.is_open_repeat) {
                if opts.include_repeats && start_bl.is_open_repeat {
                    let _ = writeln!(xml, "      <barline location=\"left\">");
                    let _ = writeln!(xml, "        <bar-style>heavy-light</bar-style>");
                    let _ = writeln!(xml, "        <repeat direction=\"forward\"/>");
                    let _ = writeln!(xml, "      </barline>");
                } else if start_bl.is_double_bar {
                    let _ = writeln!(xml, "      <barline location=\"left\">");
                    let _ = writeln!(xml, "        <bar-style>light-light</bar-style>");
                    let _ = writeln!(xml, "      </barline>");
                }
            }

            // Attributes on bar 1 or time signature change
            if bi == 0 || prev_ts != Some(ts) {
                let _ = writeln!(xml, "      <attributes>");
                if bi == 0 {
                    let _ = writeln!(xml, "        <divisions>{divisions}</divisions>");
                    if mode != MusicXmlTrackMode::Percussion {
                        let _ = writeln!(xml, "        <key><fifths>0</fifths></key>");
                    }
                }
                let _ = writeln!(xml, "        <time>");
                let _ = writeln!(xml, "          <beats>{}</beats>", ts.0);
                let _ = writeln!(xml, "          <beat-type>{}</beat-type>", ts.1);
                let _ = writeln!(xml, "        </time>");
                if bi == 0 {
                    match mode {
                        MusicXmlTrackMode::Percussion => {
                            let _ = writeln!(xml, "        <clef>");
                            let _ = writeln!(xml, "          <sign>percussion</sign>");
                            let _ = writeln!(xml, "          <line>2</line>");
                            let _ = writeln!(xml, "        </clef>");
                        }
                        MusicXmlTrackMode::StandardNotation => {
                            let _ = writeln!(xml, "        <clef>");
                            let _ = writeln!(xml, "          <sign>{}</sign>", std_clef.0);
                            let _ = writeln!(xml, "          <line>{}</line>", std_clef.1);
                            if std_clef.2 != 0 {
                                let _ = writeln!(
                                    xml,
                                    "          <clef-octave-change>{}</clef-octave-change>",
                                    std_clef.2
                                );
                            }
                            let _ = writeln!(xml, "        </clef>");
                        }
                        MusicXmlTrackMode::Tab => {
                            let _ = writeln!(xml, "        <clef>");
                            let _ = writeln!(xml, "          <sign>TAB</sign>");
                            let _ = writeln!(xml, "          <line>5</line>");
                            let _ = writeln!(xml, "        </clef>");
                            let _ = writeln!(xml, "        <staff-details>");
                            let _ = writeln!(xml, "          <staff-lines>{str_limit}</staff-lines>");
                            for s in 0..str_limit {
                                // MusicXML staff-tuning line 1 = lowest-pitched open string (uncapoed)
                                let pitch = base_midi[s].clamp(0, 127) as u8;
                                let (step, alter, octave) = midi_to_step_alter_octave(pitch);
                                let _ = writeln!(xml, "          <staff-tuning line=\"{}\">", s + 1);
                                let _ = writeln!(xml, "            <tuning-step>{step}</tuning-step>");
                                if alter != 0 {
                                    let _ = writeln!(
                                        xml,
                                        "            <tuning-alter>{alter}</tuning-alter>"
                                    );
                                }
                                let _ = writeln!(
                                    xml,
                                    "            <tuning-octave>{octave}</tuning-octave>"
                                );
                                let _ = writeln!(xml, "          </staff-tuning>");
                            }
                            if capo_shift > 0 {
                                let _ = writeln!(xml, "          <capo>{capo_shift}</capo>");
                            }
                            let _ = writeln!(xml, "        </staff-details>");
                        }
                    }
                }
                let _ = writeln!(xml, "      </attributes>");
                prev_ts = Some(ts);
            }

            // Rehearsal / section marks on Part 1
            if p_idx == 0 {
                for sec in &song.sections {
                    if sec.space >= b_start && sec.space < b_end && !sec.name.trim().is_empty() {
                        let _ = writeln!(xml, "      <direction placement=\"above\">");
                        let _ = writeln!(xml, "        <direction-type>");
                        let _ = writeln!(
                            xml,
                            "          <rehearsal>{}</rehearsal>",
                            xml_escape(sec.name.trim())
                        );
                        let _ = writeln!(xml, "        </direction-type>");
                        let _ = writeln!(xml, "      </direction>");
                    }
                }
            }

            // Initial / mid-song tempo changes on Part 1
            if p_idx == 0 {
                let mut bar_bpm: Option<f64> = if bi == 0 {
                    Some(song.effective_initial_bpm())
                } else {
                    None
                };
                if let Some(&bpm) = tempo_by_plain.range(b_start..b_end).next().map(|(_, v)| v) {
                    bar_bpm = Some(bpm as f64);
                }
                if let Some(bpm) = bar_bpm {
                    let bpm_clamped = bpm.clamp(20.0, 500.0);
                    let _ = writeln!(xml, "      <direction placement=\"above\">");
                    let _ = writeln!(xml, "        <direction-type>");
                    let _ = writeln!(xml, "          <metronome>");
                    let _ = writeln!(xml, "            <beat-unit>quarter</beat-unit>");
                    let _ = writeln!(
                        xml,
                        "            <per-minute>{}</per-minute>",
                        bpm_clamped.round() as u16
                    );
                    let _ = writeln!(xml, "          </metronome>");
                    let _ = writeln!(xml, "        </direction-type>");
                    let _ = writeln!(xml, "        <sound tempo=\"{bpm_clamped:.2}\"/>");
                    let _ = writeln!(xml, "      </direction>");
                }
            }

            // Extended mid-song track title annotations
            for (_, ext_title) in tr.ext_titles.range(b_start..b_end) {
                let t = ext_title.trim();
                if !t.is_empty() {
                    let _ = writeln!(xml, "      <direction placement=\"above\">");
                    let _ = writeln!(xml, "        <direction-type>");
                    let _ = writeln!(xml, "          <words>{}</words>", xml_escape(t));
                    let _ = writeln!(xml, "        </direction-type>");
                    let _ = writeln!(xml, "      </direction>");
                }
            }

            // Percussion hits do not ring across barlines.
            if mode == MusicXmlTrackMode::Percussion {
                sounding = [None; 8];
            }

            // Build event breakpoints grouped by tick_in_bar
            let mut grouped: BTreeMap<i64, Vec<(usize, u8)>> = BTreeMap::new();
            for ev in &bar_events[bi] {
                grouped
                    .entry(ev.tick_in_bar)
                    .or_default()
                    .push((ev.sp_idx, ev.velocity));
            }

            let mut slices: Vec<MeasureSlice> = Vec::new();
            let push_slice = |slices: &mut Vec<MeasureSlice>,
                              dur: i64,
                              notes: Vec<(usize, SoundingNote, bool)>| {
                if dur <= 0 {
                    return;
                }
                if let Some(prev) = slices.last_mut() {
                    if can_merge_with_prev(prev, &notes) {
                        prev.dur += dur;
                        for (a, b) in prev.notes.iter_mut().zip(notes.iter()) {
                            a.2 = b.2;
                        }
                        return;
                    }
                }
                slices.push(MeasureSlice { dur, notes });
            };

            let mut cur_tick: i64 = 0;
            let event_ticks: Vec<i64> = grouped.keys().copied().collect();

            // If a note is tied over from the previous bar and nothing strikes at tick 0,
            // hold it cleanly until the first event tick (or end of measure).
            if event_ticks.first().copied() != Some(0) {
                let next_tick = event_ticks.first().copied().unwrap_or(measure_ticks);
                let dur = next_tick.saturating_sub(0);
                if dur > 0 {
                    let active_slice: Vec<(usize, SoundingNote, bool)> = (0..str_limit)
                        .filter_map(|s| {
                            sounding[s].map(|mut n| {
                                n.started_in_slice = false;
                                let cont = !n.is_muted
                                    && if let Some(&first_ev) = event_ticks.first() {
                                        let next_sp: Vec<usize> =
                                            grouped[&first_ev].iter().map(|&(idx, _)| idx).collect();
                                        string_continues_past(tr, s, str_limit, &next_sp)
                                    } else {
                                        mode != MusicXmlTrackMode::Percussion
                                            && bi + 1 < bar_count
                                            && string_continues_into_next_bar(
                                                tr,
                                                s,
                                                str_limit,
                                                &bar_events[bi + 1],
                                            )
                                    };
                                (s, n, cont)
                            })
                        })
                        .collect();
                    push_slice(&mut slices, dur, active_slice);
                    cur_tick = next_tick;
                }
            }

            for (ei, &ev_tick) in event_ticks.iter().enumerate() {
                let next_tick = event_ticks.get(ei + 1).copied().unwrap_or(measure_ticks);
                let ev_items = &grouped[&ev_tick];

                // Mark carried notes as not started in this slice yet
                for slot in &mut sounding[..str_limit] {
                    if let Some(n) = slot.as_mut() {
                        n.started_in_slice = false;
                    }
                }

                let any_note_ev = ev_items.iter().any(|&(sp_idx, _)| {
                    tr.spaces[sp_idx].notes[..str_limit].iter().any(|&v| v != 0)
                });
                if tr.dont_let_ring && any_note_ev {
                    for slot in &mut sounding[..str_limit] {
                        *slot = None;
                    }
                }

                for &(sp_idx, cur_vel) in ev_items {
                    let sp = &tr.spaces[sp_idx];
                    for s in 0..str_limit {
                        let val = sp.notes[s];
                        if val == 0 {
                            continue;
                        }
                        if val == STOPPED_STRING {
                            sounding[s] = None;
                        } else if val == MUTED_STRING {
                            if opts.include_muted_strings {
                                let eff = sp.effects[s];
                                let vel = if eff == 0x28 {
                                    ((cur_vel as f32) * 0.85).round().clamp(1.0, 127.0) as u8
                                } else {
                                    cur_vel
                                };
                                let pitch_midi =
                                    (base_midi[s] + capo_shift + oct_shift_semitones).clamp(0, 127)
                                        as u8;
                                sounding[s] = Some(SoundingNote {
                                    pitch_midi,
                                    fret: 0,
                                    is_muted: true,
                                    effect: eff,
                                    velocity: vel,
                                    started_in_slice: true,
                                });
                            } else {
                                sounding[s] = None;
                            }
                        } else if val >= 0x80 {
                            let fret = val - 0x80;
                            let eff = sp.effects[s];
                            let vel = if eff == 0x28 {
                                ((cur_vel as f32) * 0.85).round().clamp(1.0, 127.0) as u8
                            } else {
                                cur_vel
                            };
                            let pitch_midi = (base_midi[s]
                                + capo_shift
                                + fret as i16
                                + oct_shift_semitones)
                                .clamp(0, 127) as u8;
                            sounding[s] = Some(SoundingNote {
                                pitch_midi,
                                fret,
                                is_muted: false,
                                effect: eff,
                                velocity: vel,
                                started_in_slice: true,
                            });
                        }
                    }
                }

                let dur = next_tick.saturating_sub(ev_tick);
                if dur > 0 {
                    let active_slice: Vec<(usize, SoundingNote, bool)> = (0..str_limit)
                        .filter_map(|s| {
                            sounding[s].map(|n| {
                                let cont = !n.is_muted
                                    && if let Some(&nt) = event_ticks.get(ei + 1) {
                                        let next_sp: Vec<usize> =
                                            grouped[&nt].iter().map(|&(idx, _)| idx).collect();
                                        string_continues_past(tr, s, str_limit, &next_sp)
                                    } else {
                                        mode != MusicXmlTrackMode::Percussion
                                            && bi + 1 < bar_count
                                            && string_continues_into_next_bar(
                                                tr,
                                                s,
                                                str_limit,
                                                &bar_events[bi + 1],
                                            )
                                    };
                                (s, n, cont)
                            })
                        })
                        .collect();
                    push_slice(&mut slices, dur, active_slice);
                    cur_tick = next_tick;
                }

                // Drop muted hits right after emitting them so they never tie forward
                for slot in &mut sounding[..str_limit] {
                    if slot.is_some_and(|n| n.is_muted) {
                        *slot = None;
                    }
                }
            }

            if cur_tick < measure_ticks {
                push_slice(&mut slices, measure_ticks - cur_tick, Vec::new());
            }

            let mut bar_accidentals: BTreeMap<(&'static str, i32), i8> = BTreeMap::new();
            if slices.len() == 1 && slices[0].notes.is_empty() {
                write_whole_measure_rest(&mut xml, measure_ticks);
            } else {
                for slice in slices {
                    if slice.notes.is_empty() {
                        write_rest_chunks(&mut xml, slice.dur, divisions);
                    } else {
                        write_chord_slice(
                            &mut xml,
                            tr,
                            mode,
                            &slice.notes,
                            slice.dur,
                            divisions,
                            &mut bar_accidentals,
                        );
                    }
                }
            }

            // Right barline (repeat close / final barline)
            if opts.include_repeats && end_bl.is_close_repeat {
                let times = (end_bl.repeat_count.max(1) as usize) + 1;
                let _ = writeln!(xml, "      <barline location=\"right\">");
                let _ = writeln!(xml, "        <bar-style>light-heavy</bar-style>");
                let _ = writeln!(
                    xml,
                    "        <repeat direction=\"backward\" times=\"{times}\"/>"
                );
                let _ = writeln!(xml, "      </barline>");
            } else if bi + 1 == bar_count {
                let _ = writeln!(xml, "      <barline location=\"right\">");
                let _ = writeln!(xml, "        <bar-style>light-heavy</bar-style>");
                let _ = writeln!(xml, "      </barline>");
            }

            let _ = writeln!(xml, "    </measure>");
        }

        let _ = writeln!(xml, "  </part>");
    }

    let _ = writeln!(xml, "</score-partwise>");
    xml
}

fn string_continues_past(tr: &Track, s: usize, str_limit: usize, next_sp_indices: &[usize]) -> bool {
    if tr.dont_let_ring
        && next_sp_indices
            .iter()
            .any(|&idx| tr.spaces[idx].notes[..str_limit].iter().any(|&v| v != 0))
    {
        return false;
    }
    for &idx in next_sp_indices {
        if tr.spaces[idx].notes[s] != 0 {
            return false;
        }
    }
    true
}

fn string_continues_into_next_bar(
    tr: &Track,
    s: usize,
    str_limit: usize,
    next_bar_events: &[TrackColEvent],
) -> bool {
    let at_zero: Vec<usize> = next_bar_events
        .iter()
        .filter(|e| e.tick_in_bar == 0)
        .map(|e| e.sp_idx)
        .collect();
    if at_zero.is_empty() {
        return true;
    }
    string_continues_past(tr, s, str_limit, &at_zero)
}
