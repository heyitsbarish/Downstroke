//! Delay track effect: echoes played as real MIDI notes, so they work with the built-in
//! synth, external MIDI devices and exported MIDI files alike.
//!
//! Echoes get MIDI channels of their own where any are free. That lets them ring over the
//! track's next note (a note-off silences every copy of that pitch on its channel) and be
//! panned separately for ping pong.

use crate::model::Song;
use serde_json::Value;

/// Note lengths offered for the delay time: (stored key, label, length in 16th-note spaces).
pub const NOTE_TIMES: &[(&str, &str, f64)] = &[
    ("1/1", "Whole note", 16.0),
    ("1/2.", "Dotted half", 12.0),
    ("1/2", "Half note", 8.0),
    ("1/4.", "Dotted quarter", 6.0),
    ("1/4", "Quarter note", 4.0),
    ("1/8.", "Dotted eighth", 3.0),
    ("1/4t", "Quarter triplet", 8.0 / 3.0),
    ("1/8", "Eighth note", 2.0),
    ("1/16.", "Dotted sixteenth", 1.5),
    ("1/8t", "Eighth triplet", 4.0 / 3.0),
    ("1/16", "Sixteenth note", 1.0),
    ("1/16t", "Sixteenth triplet", 2.0 / 3.0),
    ("1/32", "Thirty-second note", 0.5),
];
const DEFAULT_NOTE: usize = 5;

pub const MIN_MS: u16 = 20;
pub const MAX_MS: u16 = 4000;

/// Share of its volume each repeat keeps at 100% feedback. Below 1 so repeats always die out.
const MAX_KEEP: f64 = 0.85;
/// Repeats quieter than this share of the original note are dropped as inaudible.
const SILENCE: f64 = 0.015;
const MAX_REPEATS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelayTime {
    /// Index into `NOTE_TIMES`; follows the tempo.
    Note(usize),
    Ms(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelayFx {
    pub time: DelayTime,
    /// 0 turns the delay off; 100 gives the longest tail.
    pub feedback: u8,
    /// Volume of the first repeat as a percentage of the original note.
    pub mix: u8,
    pub ping_pong: bool,
}

impl Default for DelayFx {
    fn default() -> Self {
        Self {
            time: DelayTime::Note(DEFAULT_NOTE),
            feedback: 40,
            mix: 50,
            ping_pong: false,
        }
    }
}

/// One planned repeat of a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Repeat {
    /// Ticks after the original note.
    pub offset: i64,
    pub velocity: u8,
    /// Which of the track's echo channels plays it.
    pub slot: usize,
}

impl DelayFx {
    pub fn is_on(&self) -> bool {
        self.feedback > 0 && self.mix > 0
    }

    /// Volume of each repeat relative to the original note (1.0 = the same).
    pub fn levels(&self) -> Vec<f64> {
        let mut out = Vec::new();
        if !self.is_on() {
            return out;
        }
        let keep = MAX_KEEP * f64::from(self.feedback.min(100)) / 100.0;
        let mut level = f64::from(self.mix.min(100)) / 100.0;
        while out.len() < MAX_REPEATS && (out.is_empty() || level >= SILENCE) {
            out.push(level);
            level *= keep;
        }
        out
    }

    /// Delay time in 16th-note spaces at `bpm`.
    pub fn spaces(&self, bpm: f64) -> f64 {
        match self.time {
            DelayTime::Note(i) => NOTE_TIMES.get(i).unwrap_or(&NOTE_TIMES[DEFAULT_NOTE]).2,
            DelayTime::Ms(ms) => f64::from(ms) * bpm / 15_000.0,
        }
    }

    pub fn repeats(&self, velocity: u8, bpm: f64, ticks_per_space: f64, channels: usize) -> Vec<Repeat> {
        let step = (self.spaces(bpm) * ticks_per_space).max(1.0);
        self.levels()
            .into_iter()
            .enumerate()
            .map(|(i, level)| Repeat {
                offset: ((i + 1) as f64 * step).round() as i64,
                // Synths play velocity on a square-law curve, so half volume is ~71% velocity.
                velocity: ((f64::from(velocity) * level.sqrt()).round() as u8).clamp(1, 127),
                slot: if self.ping_pong && channels > 1 { i % 2 } else { 0 },
            })
            .collect()
    }

    /// Pan for an echo channel: hard left/right for ping pong, otherwise the track's own.
    pub fn pan_for(&self, slot: usize, channels: usize, track_pan: u8) -> u8 {
        match (self.ping_pong && channels > 1, slot) {
            (true, 0) => 0,
            (true, _) => 127,
            _ => track_pan,
        }
    }

    pub fn time_label(&self) -> String {
        match self.time {
            DelayTime::Note(i) => NOTE_TIMES.get(i).unwrap_or(&NOTE_TIMES[DEFAULT_NOTE]).1.to_string(),
            DelayTime::Ms(ms) => format!("{ms} ms"),
        }
    }

    pub fn describe(&self) -> String {
        if !self.is_on() {
            return "Delay: off [Ext]".to_string();
        }
        format!(
            "Delay: {}, feedback {}%, mix {}%{} [Ext]",
            self.time_label(),
            self.feedback,
            self.mix,
            if self.ping_pong { ", ping pong" } else { "" }
        )
    }

    /// `[space, time, feedback, mix, ping_pong]`; time is a note length or milliseconds.
    pub fn to_json(self, space: usize) -> Value {
        let time = match self.time {
            DelayTime::Note(i) => Value::from(NOTE_TIMES.get(i).unwrap_or(&NOTE_TIMES[DEFAULT_NOTE]).0),
            DelayTime::Ms(ms) => Value::from(ms),
        };
        Value::Array(vec![space.into(), time, self.feedback.into(), self.mix.into(), self.ping_pong.into()])
    }

    pub fn from_json(item: &Value) -> Option<(usize, Self)> {
        let arr = item.as_array()?;
        let time = match arr.get(1)? {
            Value::String(key) => DelayTime::Note(NOTE_TIMES.iter().position(|t| t.0 == key)?),
            other => DelayTime::Ms(other.as_u64()?.clamp(MIN_MS.into(), MAX_MS.into()) as u16),
        };
        let percent = |i: usize| Some(arr.get(i)?.as_u64()?.min(100) as u8);
        Some((
            arr.first()?.as_u64()? as usize,
            Self {
                time,
                feedback: percent(2)?,
                mix: percent(3)?,
                ping_pong: arr.get(4).and_then(Value::as_bool).unwrap_or(false),
            },
        ))
    }
}

/// Free MIDI channels for each track's echoes: one per delayed track, plus a second for
/// ping pong if any are left. Empty means the echoes share the track's own channel.
pub fn echo_channels(song: &Song, channel_map: &[u8]) -> Vec<Vec<u8>> {
    let mut free: Vec<u8> = (0..16u8).filter(|c| *c != 9 && !channel_map.contains(c)).collect();
    let mut out = vec![Vec::new(); song.tracks.len()];
    for ping_pong_pass in [false, true] {
        for (ti, tr) in song.tracks.iter().enumerate() {
            let wants = tr
                .ext_delay
                .values()
                .any(|d| d.is_on() && (!ping_pong_pass || d.ping_pong));
            // Drums only sound on channel 10, so their echoes stay there.
            let has_first = !ping_pong_pass || !out[ti].is_empty();
            if wants && has_first && channel_map.get(ti) != Some(&9) && !free.is_empty() {
                out[ti].push(free.remove(0));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstrumentKind, Track};

    fn fx(feedback: u8, mix: u8) -> DelayFx {
        DelayFx { feedback, mix, ..DelayFx::default() }
    }

    #[test]
    fn repeats_fade_and_always_end() {
        assert!(fx(0, 100).levels().is_empty());
        assert!(fx(50, 0).levels().is_empty());
        assert_eq!(fx(1, 50).levels().len(), 1); // slapback
        let longest = fx(100, 100).levels();
        assert_eq!(longest[0], 1.0);
        assert!(longest.len() > 20 && longest.len() < MAX_REPEATS);
        assert!(longest.windows(2).all(|w| w[1] < w[0]));
    }

    #[test]
    fn timing_and_velocity() {
        let r = fx(40, 50).repeats(100, 120.0, 48.0, 1);
        assert_eq!((r[0].offset, r[0].velocity), (144, 71)); // dotted eighth, half volume
        assert_eq!(r[1].offset, 288);
        // 500 ms at 120 bpm is a quarter note.
        let ms = DelayFx { time: DelayTime::Ms(500), ..DelayFx::default() };
        assert_eq!(ms.spaces(120.0), 4.0);
    }

    #[test]
    fn json_round_trip() {
        for time in [DelayTime::Note(9), DelayTime::Ms(375)] {
            let d = DelayFx { time, feedback: 33, mix: 80, ping_pong: true };
            assert_eq!(DelayFx::from_json(&d.to_json(12)), Some((12, d)));
        }
        assert_eq!(DelayFx::from_json(&serde_json::json!([1, "9/9", 1, 1])), None);
    }

    #[test]
    fn channels_never_collide() {
        let mut song = Song::blank(16, 1);
        song.tracks = (0..14).map(|_| Track::new(InstrumentKind::Guitar6, 16, 0)).collect();
        for t in &mut song.tracks[..3] {
            t.ext_delay.insert(0, DelayFx { ping_pong: true, ..DelayFx::default() });
        }
        let map = song.compute_midi_channel_map();
        let echo = echo_channels(&song, &map);
        assert_eq!(echo.iter().map(Vec::len).sum::<usize>(), 1); // only one channel is left
        assert!(echo.iter().flatten().all(|c| *c != 9 && !map.contains(c)));
        song.tracks.truncate(3);
        let map = song.compute_midi_channel_map();
        assert!(echo_channels(&song, &map).iter().all(|c| c.len() == 2));
    }

    /// Fret 0 on one string at space 0, stopped at space 2; quarter-note delay.
    fn song_with_delay(ping_pong: bool) -> Song {
        let mut song = Song::blank(16, 2);
        song.initial_tempo = 240;
        song.tracks.truncate(1);
        let tr = &mut song.tracks[0];
        tr.volume = 100;
        tr.spaces[0].notes[0] = 0x80;
        tr.spaces[2].notes[0] = crate::model::STOPPED_STRING;
        tr.ext_delay.insert(
            0,
            DelayFx { time: DelayTime::Note(4), feedback: 30, mix: 50, ping_pong },
        );
        song
    }

    #[test]
    fn delay_survives_saving() {
        let song = song_with_delay(true);
        let bytes = crate::tbt::write_tbt_file(&song).unwrap();
        let back = crate::tbt::parse_tbt_file(&bytes).unwrap();
        assert_eq!(back.tracks[0].ext_delay, song.tracks[0].ext_delay);
    }

    #[test]
    fn exported_midi_has_a_delay_track() {
        use midly::{MetaMessage, MidiMessage, Smf, TrackEventKind};
        let song = song_with_delay(true);
        let bytes = crate::tbt::export_midi_bytes(&song, &[0], false, false, false, None);
        let smf = Smf::parse(&bytes).unwrap();
        assert_eq!(smf.tracks.len(), 3); // tempo, track, repeats
        let mut tick = 0u32;
        let mut notes = Vec::new();
        for ev in &smf.tracks[2] {
            tick += ev.delta.as_int();
            match ev.kind {
                TrackEventKind::Midi { channel, message: MidiMessage::NoteOn { vel, .. } } => {
                    notes.push((tick, channel.as_int(), vel.as_int()));
                }
                TrackEventKind::Midi { channel, message: MidiMessage::NoteOff { .. } } => {
                    notes.push((tick, channel.as_int(), 0));
                }
                TrackEventKind::Meta(MetaMessage::EndOfTrack) => {}
                _ => {}
            }
        }
        // Two spaces long, every 192 ticks, alternating channels, fading out.
        assert_eq!(&notes[..4], &[(192, 1, 71), (288, 1, 0), (384, 2, 36), (480, 2, 0)]);
        assert_eq!(notes.len() % 2, 0);

        let mut plain = song.clone();
        plain.tracks[0].ext_delay.clear();
        let bytes = crate::tbt::export_midi_bytes(&plain, &[0], false, false, false, None);
        assert_eq!(Smf::parse(&bytes).unwrap().tracks.len(), 2);
    }

    /// Plays through a real CoreMIDI port and checks what arrives, and when.
    /// Run with `cargo test -- --ignored live_playback`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs CoreMIDI and real time"]
    fn live_playback_sends_repeats() {
        use midir::os::unix::VirtualInput;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        let got: Arc<Mutex<Vec<(Instant, Vec<u8>)>>> = Arc::default();
        let sink = Arc::clone(&got);
        let _port = midir::MidiInput::new("delay-test")
            .unwrap()
            .create_virtual(
                "Downstroke Delay Test",
                move |_, msg, _| sink.lock().unwrap().push((Instant::now(), msg.to_vec())),
                (),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let opts = crate::theme::AppOptions {
            preferred_midi_port: "Downstroke Delay Test".to_string(),
            ..Default::default()
        };
        for (ping_pong, start) in [(true, 0), (false, 0)] {
            got.lock().unwrap().clear();
            let mut engine = crate::midi::MidiEngine::new();
            engine.start_playback(&song_with_delay(ping_pong), start, None, true, &opts).unwrap();
            while engine.is_playing() {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(50));
            let msgs = got.lock().unwrap().clone();
            let first = msgs.iter().find(|m| m.1[0] & 0xF0 == 0x90).unwrap().0;
            let notes: Vec<(u128, u8, u8)> = msgs
                .iter()
                .filter(|m| matches!(m.1[0] & 0xF0, 0x80 | 0x90))
                .map(|m| {
                    let vel = if m.1[0] & 0xF0 == 0x90 { m.1[2] } else { 0 };
                    (m.0.duration_since(first).as_millis(), m.1[0] & 0x0F, vel)
                })
                .collect();
            println!("ping_pong {ping_pong}: {notes:?}");
            let second = if ping_pong { 2 } else { 1 };
            let want = [(0, 0, 100), (125, 0, 0), (250, 1, 71), (375, 1, 0), (500, second, 36), (625, second, 0)];
            for (got, want) in notes.iter().zip(want) {
                assert_eq!((got.1, got.2), (want.1, want.2));
                assert!(got.0.abs_diff(want.0) < 25, "{got:?} vs {want:?}");
            }
            let pans: Vec<u8> = msgs.iter().filter(|m| m.1[0] == 0xB1 && m.1[1] == 10).map(|m| m.1[2]).collect();
            assert_eq!(pans.last(), Some(&if ping_pong { 0 } else { 64 }));
        }
    }
}
