//! Delay track effect: echoes played as real MIDI notes, so they work with the built-in
//! synth, external MIDI devices and exported MIDI files alike.
//!
//! A repeat replays the original's pitch bends and other controller changes one delay later.
//! Those act on a whole channel, so on tracks that bend, each repeat needs its own channel.
//!
//! Echoes get MIDI channels of their own where any are free. That lets them ring over the
//! track's next note (a note-off silences every copy of that pitch on its channel) and be
//! panned separately for ping pong.

use crate::model::{track_fx, Song, Track};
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

    /// Ticks from a note to its `nth` repeat (counting from 1).
    pub fn offset(&self, nth: usize, bpm: f64, ticks_per_space: f64) -> i64 {
        (nth as f64 * (self.spaces(bpm) * ticks_per_space).max(1.0)).round() as i64
    }

    /// Repeats of a note. `separate` puts each on its own channel and leaves out the
    /// quietest ones when channels run out, since they would sound out of tune.
    pub fn repeats(
        &self,
        velocity: u8,
        bpm: f64,
        ticks_per_space: f64,
        channels: usize,
        separate: bool,
    ) -> Vec<Repeat> {
        let limit = if separate && channels > 0 { channels } else { MAX_REPEATS };
        self.levels()
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(i, level)| Repeat {
                offset: self.offset(i + 1, bpm, ticks_per_space),
                // Synths play velocity on a square-law curve, so half volume is ~71% velocity.
                velocity: ((f64::from(velocity) * level.sqrt()).round() as u8).clamp(1, 127),
                slot: if separate && channels > 0 {
                    i
                } else if self.ping_pong && channels > 1 {
                    i % 2
                } else {
                    0
                },
            })
            .collect()
    }

    /// Pan for an echo channel: hard left/right for ping pong, otherwise the track's own.
    pub fn pan_for(&self, slot: usize, channels: usize, track_pan: u8) -> u8 {
        match (self.ping_pong && channels > 1, slot % 2) {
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

/// Whether the track changes pitch bend, so its repeats can't share a channel.
pub fn needs_separate_channels(tr: &Track) -> bool {
    tr.track_effects.values().flatten().any(|e| e.id == track_fx::PITCH_BEND)
}

/// Free MIDI channels for each track's echoes, shared out one at a time: every delayed
/// track gets one, then a second for ping pong or one per repeat on tracks that bend.
/// Empty means the echoes share the track's own channel.
pub fn echo_channels(song: &Song, channel_map: &[u8]) -> Vec<Vec<u8>> {
    let mut free = (0..16u8).filter(|c| *c != 9 && !channel_map.contains(c));
    let wanted: Vec<usize> = song
        .tracks
        .iter()
        .enumerate()
        .map(|(ti, tr)| {
            // Drums only sound on channel 10, so their echoes stay there.
            if channel_map.get(ti) == Some(&9) {
                return 0;
            }
            let separate = needs_separate_channels(tr);
            tr.ext_delay
                .values()
                .map(|d| match d.levels().len() {
                    0 => 0,
                    n if separate => n,
                    n => n.min(if d.ping_pong { 2 } else { 1 }),
                })
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = vec![Vec::new(); song.tracks.len()];
    for round in 0..wanted.iter().copied().max().unwrap_or(0) {
        for (ti, &want) in wanted.iter().enumerate() {
            if want > round {
                out[ti].extend(free.next());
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
        let r = fx(40, 50).repeats(100, 120.0, 48.0, 1, false);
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

    /// Two notes: the first bends up while its repeats are still sounding.
    fn song_with_bend() -> Song {
        let mut song = song_with_delay(false);
        let tr = &mut song.tracks[0];
        tr.spaces[2].notes[0] = 0;
        tr.spaces[8].notes[0] = crate::model::STOPPED_STRING;
        for (sp, cents) in [(0, 0i16), (2, 200), (8, 0)] {
            tr.track_effects.insert(
                sp,
                vec![crate::model::TrackEffectChange { id: track_fx::PITCH_BEND, value: cents as u16 }],
            );
        }
        song
    }

    #[test]
    fn bends_get_a_channel_per_repeat() {
        let song = song_with_bend();
        let levels = song.tracks[0].ext_delay[&0].levels().len();
        let map = song.compute_midi_channel_map();
        assert_eq!(echo_channels(&song, &map)[0].len(), levels);
        // Short on channels: fewer repeats rather than out-of-tune ones.
        let r = song.tracks[0].ext_delay[&0].repeats(100, 240.0, 48.0, 2, true);
        assert_eq!(r.iter().map(|r| r.slot).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn exported_repeats_bend_one_delay_later() {
        use midly::{MidiMessage, Smf, TrackEventKind};
        let bytes = crate::tbt::export_midi_bytes(&song_with_bend(), &[0], false, false, false, None);
        let smf = Smf::parse(&bytes).unwrap();
        let bends = |track: usize, ch: u8| {
            let mut tick = 0u32;
            let mut out = Vec::new();
            for ev in &smf.tracks[track] {
                tick += ev.delta.as_int();
                if let TrackEventKind::Midi { channel, message: MidiMessage::PitchBend { bend } } = ev.kind {
                    if channel.as_int() == ch {
                        out.push((tick, bend.as_int()));
                    }
                }
            }
            out
        };
        let up = bends(1, 0).into_iter().find(|b| b.1 > 0).unwrap();
        assert_eq!(up.0, 96);
        for nth in 1..=3u32 {
            let echoed: Vec<_> = bends(2, nth as u8).into_iter().filter(|b| b.1 > 0).collect();
            assert_eq!(echoed, [(up.0 + nth * 192, up.1)]);
        }
    }

    /// Plays through a real CoreMIDI port and checks what arrives, and when.
    /// Run with `cargo test -- --ignored live_playback`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs CoreMIDI and real time"]
    fn live_playback_bends_repeats_in_time() {
        let msgs = play_and_record(&song_with_bend());
        let up = |ch: u8| {
            msgs.iter()
                .filter(|m| m.1[0] == 0xE0 | ch && m.1[2] > 0x40)
                .map(|m| m.0)
                .collect::<Vec<_>>()
        };
        let start = up(0)[0];
        for nth in 1..=3u8 {
            let times: Vec<_> = up(nth).iter().map(|t| t.duration_since(start).as_millis()).collect();
            println!("repeat {nth} bends up after {times:?} ms");
            assert_eq!(times.len(), 1);
            assert!(times[0].abs_diff(u128::from(nth) * 250) < 25, "{times:?}");
        }
    }

    #[cfg(target_os = "macos")]
    fn play_and_record(song: &Song) -> Vec<(std::time::Instant, Vec<u8>)> {
        use midir::os::unix::VirtualInput;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        let got: Arc<Mutex<Vec<(Instant, Vec<u8>)>>> = Arc::default();
        let sink = Arc::clone(&got);
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("Downstroke Delay Test {id}");
        let _port = midir::MidiInput::new("delay-test")
            .unwrap()
            .create_virtual(
                &name,
                move |_, msg, _| sink.lock().unwrap().push((Instant::now(), msg.to_vec())),
                (),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let opts = crate::theme::AppOptions {
            preferred_midi_port: name.clone(),
            ..Default::default()
        };
        let mut engine = crate::midi::MidiEngine::new();
        engine.start_playback(song, 0, None, true, &opts).unwrap();
        while engine.is_playing() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(50));
        let msgs = got.lock().unwrap().clone();
        msgs
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs CoreMIDI and real time"]
    fn live_playback_sends_repeats() {
        for ping_pong in [true, false] {
            let msgs = play_and_record(&song_with_delay(ping_pong));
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
