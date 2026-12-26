use crate::editor::PlayWhileEditingMode;
use crate::model::{
    track_fx, Song, MUTED_STRING, OPEN_STRING_TO_MIDI_NOTE, OPEN_STRING_TO_MIDI_NOTE_LE6A,
    STOPPED_STRING,
};
use crate::theme::AppOptions;
#[cfg(target_os = "macos")]
use crate::apple_synth::AppleSynth;
use midir::{MidiOutput, MidiOutputConnection};
use crate::delay::{DelayFx, Repeat};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(not(target_os = "macos"))]
use std::fs::File;
#[cfg(target_os = "windows")]
use std::fs::OpenOptions;
#[cfg(not(target_os = "macos"))]
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TICKS_PER_SPACE: f64 = 48.0;
#[cfg(not(target_os = "macos"))]
pub const RSYNTH_PIPE_PORT_NAME: &str = "rSynth (Direct Link)";
#[cfg(not(target_os = "macos"))]
pub const RSYNTH_PIPE_PATH: &str = r"\\.\pipe\rsynth-midi";

/// macOS: Apple's built-in General MIDI synth, used when no CoreMIDI destination is chosen.
#[cfg(target_os = "macos")]
pub const BUILTIN_SYNTH_PORT_NAME: &str = "Apple DLS Synth";

enum ActiveOutput {
    Midir(MidiOutputConnection),
    #[cfg(not(target_os = "macos"))]
    Pipe(File),
    #[cfg(target_os = "macos")]
    Builtin(AppleSynth),
}

#[cfg(target_os = "windows")]
fn wait_rsynth_pipe_ready(timeout_ms: u32) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
    }
    let wide: Vec<u16> = "\\\\.\\pipe\\rsynth-midi\0".encode_utf16().collect();
    unsafe { WaitNamedPipeW(wide.as_ptr(), timeout_ms) != 0 }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn is_rsynth_virtual_midi_port(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed == "rSynth" || trimmed.starts_with("rSynth:")
}

#[cfg(not(target_os = "macos"))]
pub fn probe_rsynth_pipe() -> bool {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
            fn GetLastError() -> u32;
        }
        const ERROR_SEM_TIMEOUT: u32 = 121;
        const ERROR_PIPE_BUSY: u32 = 231;

        let wide: Vec<u16> = "\\\\.\\pipe\\rsynth-midi\0".encode_utf16().collect();
        let ok = unsafe { WaitNamedPipeW(wide.as_ptr(), 1) };
        if ok != 0 {
            return true;
        }
        let err = unsafe { GetLastError() };
        err == ERROR_PIPE_BUSY || err == ERROR_SEM_TIMEOUT
    }
    #[cfg(not(target_os = "windows"))]
    {
        let Ok(midi_out) = MidiOutput::new("Rabit-Probe") else {
            return false;
        };
        midi_out.ports().iter().any(|p| {
            midi_out
                .port_name(p)
                .ok()
                .map(|n| is_rsynth_virtual_midi_port(&n))
                .unwrap_or(false)
        })
    }
}

#[derive(Clone, Debug)]
pub struct MidiPortInfo {
    pub index: usize,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackShared {
    pub is_playing: bool,
    pub current_plain_space: usize,
    pub current_bar: usize,
    pub current_bpm: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct LiveMetronomeConfig {
    pub enabled: bool,
    pub volume: u8,
    pub accent_first: bool,
    pub drum: u8,
}

impl Default for LiveMetronomeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 96,
            accent_first: true,
            drum: 37,
        }
    }
}

#[derive(Default)]
struct LiveTrackMix {
    silenced: Vec<bool>,
    active_notes: Vec<(u8, [Option<u8>; 8])>,
}

pub struct MidiEngine {
    conn: Arc<Mutex<Option<ActiveOutput>>>,
    selected_port_name: String,
    shared: Arc<Mutex<PlaybackShared>>,
    metro_cfg: Arc<Mutex<LiveMetronomeConfig>>,
    live_mix: Arc<Mutex<LiveTrackMix>>,
    stop_flag: Arc<AtomicBool>,
    play_thread: Option<JoinHandle<()>>,
    preview_notes: Arc<Mutex<Vec<(usize, u8, u8)>>>,
    preview_gen: Arc<AtomicU64>,
}

impl Default for MidiEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiEngine {
    pub fn new() -> Self {
        Self {
            conn: Arc::new(Mutex::new(None)),
            selected_port_name: String::new(),
            shared: Arc::new(Mutex::new(PlaybackShared::default())),
            metro_cfg: Arc::new(Mutex::new(LiveMetronomeConfig::default())),
            live_mix: Arc::new(Mutex::new(LiveTrackMix::default())),
            stop_flag: Arc::new(AtomicBool::new(false)),
            play_thread: None,
            preview_notes: Arc::new(Mutex::new(Vec::new())),
            preview_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn sync_track_mix(&self, song: &Song, current_track_only: Option<usize>) {
        let any_solo = song.tracks.iter().any(|t| t.ui_solo);
        if let Ok(mut mix) = self.live_mix.lock() {
            mix.silenced.resize(song.tracks.len(), false);
            for (ti, tr) in song.tracks.iter().enumerate() {
                let silenced = current_track_only.is_some_and(|only| ti != only)
                    || tr.ui_muted
                    || (current_track_only.is_none() && any_solo && !tr.ui_solo);
                mix.silenced[ti] = silenced;
                if silenced {
                    if let Some((ch, notes)) = mix.active_notes.get_mut(ti) {
                        for slot in notes.iter_mut() {
                            if let Some(midi_note) = slot.take() {
                                Self::send_raw(&self.conn, &[0x80 | *ch, midi_note, 0]);
                            }
                        }
                    }
                }
            }
        }
        if let Ok(mut prev) = self.preview_notes.lock() {
            prev.retain(|&(ti, ch, note)| {
                let silenced = song
                    .tracks
                    .get(ti)
                    .is_some_and(|tr| tr.ui_muted || (any_solo && !tr.ui_solo));
                if silenced {
                    Self::send_raw(&self.conn, &[0x80 | ch, note, 0]);
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn update_metronome(&self, opts: &AppOptions) {
        if let Ok(mut cfg) = self.metro_cfg.lock() {
            cfg.enabled = opts.metronome_enabled;
            cfg.volume = opts.metronome_volume;
            cfg.accent_first = opts.accent_first_beat;
            cfg.drum = opts.metronome_drum & 0x7F;
        }
    }

    pub fn list_outputs() -> Vec<MidiPortInfo> {
        let mut list = Vec::new();
        #[cfg(target_os = "macos")]
        list.push(MidiPortInfo {
            index: 0,
            name: BUILTIN_SYNTH_PORT_NAME.to_string(),
        });
        #[cfg(not(target_os = "macos"))]
        if probe_rsynth_pipe() {
            list.push(MidiPortInfo {
                index: 0,
                name: RSYNTH_PIPE_PORT_NAME.to_string(),
            });
        }
        if let Ok(midi_out) = MidiOutput::new("Downstroke-Enum") {
            for p in midi_out.ports() {
                if let Ok(name) = midi_out.port_name(&p) {
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    if is_rsynth_virtual_midi_port(&name) {
                        continue;
                    }
                    let index = list.len();
                    list.push(MidiPortInfo { index, name });
                }
            }
        }
        list
    }

    pub fn connected_port_name(&self) -> &str {
        &self.selected_port_name
    }

    pub fn is_connected(&self) -> bool {
        self.conn
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub fn open_port(&mut self, preferred_name: &str) -> Result<String, String> {
        self.stop();

        // macOS: an empty choice (or the built-in name) means Apple's DLS synth.
        #[cfg(target_os = "macos")]
        if preferred_name.is_empty() || preferred_name == BUILTIN_SYNTH_PORT_NAME {
            let already = self
                .conn
                .lock()
                .map(|g| matches!(g.as_ref(), Some(ActiveOutput::Builtin(_))))
                .unwrap_or(false);
            if !already {
                if let Ok(mut guard) = self.conn.lock() {
                    if let Some(ActiveOutput::Midir(conn)) = guard.take() {
                        conn.close();
                    }
                }
                let synth = AppleSynth::new()
                    .map_err(|e| format!("Could not start {BUILTIN_SYNTH_PORT_NAME}: {e}"))?;
                if let Ok(mut guard) = self.conn.lock() {
                    *guard = Some(ActiveOutput::Builtin(synth));
                }
            }
            self.selected_port_name = BUILTIN_SYNTH_PORT_NAME.to_string();
            return Ok(BUILTIN_SYNTH_PORT_NAME.to_string());
        }

        // Keep an already-open rSynth Direct Link pipe handle only if rSynth is still active
        #[cfg(not(target_os = "macos"))]
        if preferred_name == RSYNTH_PIPE_PORT_NAME {
            let already_pipe = self
                .conn
                .lock()
                .map(|guard| matches!(guard.as_ref(), Some(ActiveOutput::Pipe(_))))
                .unwrap_or(false);
            if already_pipe {
                if probe_rsynth_pipe() {
                    self.selected_port_name = RSYNTH_PIPE_PORT_NAME.to_string();
                    return Ok(RSYNTH_PIPE_PORT_NAME.to_string());
                } else if let Ok(mut guard) = self.conn.lock() {
                    *guard = None;
                }
            }
        }

        if let Ok(mut guard) = self.conn.lock() {
            if let Some(old) = guard.take() {
                if let ActiveOutput::Midir(conn) = old {
                    conn.close();
                }
            }
        }
        self.selected_port_name.clear();

        #[cfg(not(target_os = "macos"))]
        if preferred_name == RSYNTH_PIPE_PORT_NAME {
            #[cfg(target_os = "windows")]
            {
                if !probe_rsynth_pipe() {
                    return Err(format!(
                        "Could not detect {RSYNTH_PIPE_PORT_NAME} ({RSYNTH_PIPE_PATH}). Start rSynth or switch to the default MIDI output."
                    ));
                }
                let mut last_err = None;
                for attempt in 0..6 {
                    match OpenOptions::new().write(true).open(RSYNTH_PIPE_PATH) {
                        Ok(file) => {
                            if let Ok(mut guard) = self.conn.lock() {
                                *guard = Some(ActiveOutput::Pipe(file));
                            }
                            self.selected_port_name = RSYNTH_PIPE_PORT_NAME.to_string();
                            return Ok(RSYNTH_PIPE_PORT_NAME.to_string());
                        }
                        Err(e) => {
                            let is_busy = e.raw_os_error() == Some(231)
                                || e.kind() == std::io::ErrorKind::WouldBlock;
                            last_err = Some(e);
                            if is_busy && attempt < 5 {
                                let _ = wait_rsynth_pipe_ready(150);
                                thread::sleep(Duration::from_millis(12));
                                continue;
                            }
                            break;
                        }
                    }
                }
                let err_desc = last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "unknown error".to_string());
                return Err(format!(
                    "Could not connect to {RSYNTH_PIPE_PORT_NAME} ({RSYNTH_PIPE_PATH}): {err_desc}. Start rSynth first."
                ));
            }
            #[cfg(not(target_os = "windows"))]
            {
                let midi_out = MidiOutput::new("Downstroke")
                    .map_err(|e| format!("Could not initialize MIDI output: {e}"))?;
                let matched = midi_out.ports().into_iter().find(|p| {
                    midi_out
                        .port_name(p)
                        .ok()
                        .map(|n| is_rsynth_virtual_midi_port(&n))
                        .unwrap_or(false)
                });
                let Some(port) = matched else {
                    return Err(format!(
                        "Could not detect {RSYNTH_PIPE_PORT_NAME} virtual MIDI port. Start rSynth or switch to another MIDI output."
                    ));
                };
                let conn = midi_out
                    .connect(&port, "rabit-rsynth")
                    .map_err(|e| format!("Failed connecting to {RSYNTH_PIPE_PORT_NAME}: {e}"))?;
                if let Ok(mut guard) = self.conn.lock() {
                    *guard = Some(ActiveOutput::Midir(conn));
                }
                self.selected_port_name = RSYNTH_PIPE_PORT_NAME.to_string();
                return Ok(RSYNTH_PIPE_PORT_NAME.to_string());
            }
        }

        let midi_out = MidiOutput::new("Downstroke")
            .map_err(|e| format!("Could not initialize MIDI output: {e}"))?;
        let ports = midi_out.ports();
        if ports.is_empty() {
            return Err("No MIDI output devices were found on this system.".to_string());
        }

        // macOS: a chosen CoreMIDI destination that is gone is an error (the caller
        // offers to switch back to the built-in synth) rather than a silent fallback.
        #[cfg(target_os = "macos")]
        if !ports.iter().any(|p| {
            midi_out.port_name(p).is_ok_and(|name| {
                name == preferred_name || name.to_lowercase().contains(&preferred_name.to_lowercase())
            })
        }) {
            return Err(format!("MIDI output '{preferred_name}' is not connected."));
        }

        let chosen = if !preferred_name.is_empty() {
            ports
                .iter()
                .find(|p| midi_out.port_name(p).is_ok_and(|name| name == preferred_name))
                .or_else(|| {
                    ports.iter().find(|p| {
                        midi_out
                            .port_name(p)
                            .is_ok_and(|name| name.to_lowercase().contains(&preferred_name.to_lowercase()))
                    })
                })
                .unwrap_or(&ports[0])
        } else {
            ports
                .iter()
                .find(|p| {
                    midi_out
                        .port_name(p)
                        .is_ok_and(|name| name.to_lowercase().contains("wavetable"))
                })
                .unwrap_or(&ports[0])
        };

        let chosen_name = midi_out
            .port_name(chosen)
            .unwrap_or_else(|_| "MIDI Output".to_string());
        let connection = midi_out
            .connect(chosen, "downstroke-midi-out")
            .map_err(|e| format!("Failed to open MIDI device '{chosen_name}': {e}"))?;

        if let Ok(mut guard) = self.conn.lock() {
            *guard = Some(ActiveOutput::Midir(connection));
        }
        self.selected_port_name = chosen_name.clone();
        Ok(chosen_name)
    }

    pub fn ensure_connected(&mut self, preferred_name: &str) -> bool {
        if self.is_connected()
            && (preferred_name.is_empty() || self.selected_port_name == preferred_name)
        {
            return true;
        }
        self.open_port(preferred_name).is_ok()
    }

    pub fn snapshot(&self) -> PlaybackShared {
        self.shared.lock().map(|s| *s).unwrap_or_default()
    }

    pub fn is_playing(&self) -> bool {
        self.snapshot().is_playing
    }

    fn send_raw(conn_arc: &Arc<Mutex<Option<ActiveOutput>>>, msg: &[u8]) {
        if msg.is_empty() || msg.len() > 63 {
            return;
        }
        if let Ok(mut guard) = conn_arc.lock() {
            #[cfg_attr(target_os = "macos", allow(unused_mut))]
            let mut drop_pipe = false;
            match guard.as_mut() {
                Some(ActiveOutput::Midir(conn)) => {
                    let _ = conn.send(msg);
                }
                #[cfg(target_os = "macos")]
                Some(ActiveOutput::Builtin(synth)) => synth.send(msg),
                #[cfg(not(target_os = "macos"))]
                Some(ActiveOutput::Pipe(file)) => {
                    let mut pkt = [0u8; 64];
                    pkt[0] = msg.len() as u8;
                    pkt[1..1 + msg.len()].copy_from_slice(msg);
                    if file.write_all(&pkt[..1 + msg.len()]).is_err() {
                        drop_pipe = true;
                    }
                }
                None => {}
            }
            if drop_pipe {
                *guard = None;
            }
        }
    }

    fn send_all_notes_off(conn_arc: &Arc<Mutex<Option<ActiveOutput>>>) {
        for ch in 0..16u8 {
            Self::send_raw(conn_arc, &[0xB0 | ch, 123, 0]);
            Self::send_raw(conn_arc, &[0xB0 | ch, 120, 0]);
        }
    }

    pub fn preview_space(
        &mut self,
        song: &Song,
        cursor_track: usize,
        cursor_space: usize,
        mode: PlayWhileEditingMode,
        opts: &AppOptions,
    ) {
        if matches!(mode, PlayWhileEditingMode::Off) || self.is_playing() {
            return;
        }
        if !self.ensure_connected(&opts.preferred_midi_port) {
            return;
        }

        if let Ok(mut prev) = self.preview_notes.lock() {
            for (_ti, ch, note) in prev.drain(..) {
                Self::send_raw(&self.conn, &[0x80 | ch, note, 0]);
            }
        }

        let Some(anchor_tr) = song.tracks.get(cursor_track) else {
            return;
        };
        let target_plain = anchor_tr.track_space_to_plain(cursor_space);
        let channel_map = song.compute_midi_channel_map();
        let any_solo = song.tracks.iter().any(|t| t.ui_solo);

        let track_indices: Vec<usize> = match mode {
            PlayWhileEditingMode::Off => Vec::new(),
            PlayWhileEditingMode::CurrentTrack => vec![cursor_track],
            PlayWhileEditingMode::AllTracks => (0..song.tracks.len()).collect(),
        };

        let mut triggered = Vec::new();
        for ti in track_indices {
            let Some(tr) = song.tracks.get(ti) else { continue };
            if any_solo && !tr.ui_solo {
                continue;
            }
            if tr.ui_muted {
                continue;
            }
            let sp_idx = if ti == cursor_track {
                cursor_space
            } else {
                tr.plain_to_track_space(target_plain)
            };
            let Some(space) = tr.spaces.get(sp_idx) else { continue };
            let ch = channel_map[ti];

            let mut program = tr.clean_program & 0x7F;
            let mut bank = tr.midi_bank & 0x7F;
            let mut vel_base = tr.volume.min(127);
            let mut pan = tr.pan & 0x7F;
            let mut reverb = tr.reverb & 0x7F;
            let mut chorus = tr.chorus & 0x7F;
            let mut modulation = tr.modulation & 0x7F;
            let mut pitch_bend = tr.pitch_bend;

            for (&eff_sp, list) in &tr.track_effects {
                if eff_sp > sp_idx {
                    break;
                }
                for e in list {
                    match e.id {
                        track_fx::VOLUME => vel_base = (e.value & 0x7F) as u8,
                        track_fx::INSTRUMENT => {
                            program = (e.value & 0x7F) as u8;
                            if (e.value & 0x8000) != 0 {
                                bank = ((e.value >> 8) & 0x7F) as u8;
                            }
                        }
                        track_fx::PAN => pan = (e.value & 0x7F) as u8,
                        track_fx::REVERB => reverb = (e.value & 0x7F) as u8,
                        track_fx::CHORUS => chorus = (e.value & 0x7F) as u8,
                        track_fx::MODULATION => modulation = (e.value & 0x7F) as u8,
                        track_fx::PITCH_BEND => pitch_bend = e.value as i16,
                        _ => {}
                    }
                }
            }

            let cur_cc7 = tr
                .ext_cc7
                .range(..=sp_idx)
                .next_back()
                .map(|(_, &v)| v.min(127))
                .or(tr.initial_cc7)
                .unwrap_or(127);
            let cur_cc11 = tr
                .ext_cc11
                .range(..=sp_idx)
                .next_back()
                .map(|(_, &v)| v.min(127))
                .or(tr.initial_cc11)
                .unwrap_or(127);

            if opts.enable_bank_selection && bank != 0 {
                Self::send_raw(&self.conn, &[0xB0 | ch, 0x00, bank]);
            }
            Self::send_raw(&self.conn, &[0xC0 | ch, program]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x07, cur_cc7]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x0B, cur_cc11]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x0A, pan]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x5B, reverb]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x5D, chorus]);
            Self::send_raw(&self.conn, &[0xB0 | ch, 0x01, modulation]);
            let pb = (((pitch_bend as i32 + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
            Self::send_raw(&self.conn, &[0xE0 | ch, (pb & 0x7F) as u8, ((pb >> 7) & 0x7F) as u8]);

            let str_limit = (tr.string_count as usize).min(8);
            for s in 0..str_limit {
                let mut note_val = space.notes[s];
                if note_val == 0 || note_val == STOPPED_STRING {
                    continue;
                }
                let is_muted = note_val == MUTED_STRING;
                if is_muted {
                    note_val = 0x80;
                }
                let base = if song.version_number >= 0x6b {
                    OPEN_STRING_TO_MIDI_NOTE[s]
                } else {
                    OPEN_STRING_TO_MIDI_NOTE_LE6A.get(s).copied().unwrap_or(0)
                };
                let midi_note = (-0x80
                    + (tr.tuning[s] as i16)
                    + (tr.transpose_half_steps as i16)
                    + base
                    + (note_val as i16))
                    .clamp(0, 127) as u8;

                let is_soft = space.effects[s] == 0x28;
                let vel = if is_muted {
                    ((vel_base as f32 * 0.45).round() as u8).clamp(1, 127)
                } else if is_soft {
                    ((vel_base as f32 * 0.85).round() as u8).clamp(1, 127)
                } else {
                    vel_base.max(1)
                };
                Self::send_raw(&self.conn, &[0x90 | ch, midi_note, vel]);
                triggered.push((ti, ch, midi_note));
            }
        }

        if let Ok(mut prev) = self.preview_notes.lock() {
            *prev = triggered.clone();
        }

        let gen = self.preview_gen.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        if !triggered.is_empty() {
            let conn_clone = Arc::clone(&self.conn);
            let gen_clone = Arc::clone(&self.preview_gen);
            let dur_ms = u64::from(opts.preview_note_duration_ms.clamp(100, 5000));
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(dur_ms));
                if gen_clone.load(Ordering::SeqCst) != gen {
                    return;
                }
                for (_ti, ch, note) in triggered {
                    Self::send_raw(&conn_clone, &[0x80 | ch, note, 0]);
                }
            });
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.play_thread.take() {
            let _ = handle.join();
        }
        Self::send_all_notes_off(&self.conn);
        if let Ok(mut s) = self.shared.lock() {
            s.is_playing = false;
        }
    }

    pub fn start_playback(
        &mut self,
        song: &Song,
        start_plain: usize,
        current_track_only: Option<usize>,
        ignore_repeats: bool,
        opts: &AppOptions,
    ) -> Result<(), String> {
        self.stop();
        self.open_port(&opts.preferred_midi_port).map(|_| ())?;
        self.update_metronome(opts);

        let song_clone = song.clone();
        let enable_bank = opts.enable_bank_selection;

        let conn_arc = Arc::clone(&self.conn);
        let shared_arc = Arc::clone(&self.shared);
        let metro_arc = Arc::clone(&self.metro_cfg);
        let live_mix_arc = Arc::clone(&self.live_mix);
        let stop_arc = Arc::clone(&self.stop_flag);
        stop_arc.store(false, Ordering::SeqCst);

        if let Ok(mut mix) = live_mix_arc.lock() {
            let ch_map = song_clone.compute_midi_channel_map();
            let any_solo = song_clone.tracks.iter().any(|t| t.ui_solo);
            mix.silenced = (0..song_clone.tracks.len())
                .map(|ti| {
                    current_track_only.is_some_and(|only| ti != only)
                        || song_clone.tracks[ti].ui_muted
                        || (current_track_only.is_none() && any_solo && !song_clone.tracks[ti].ui_solo)
                })
                .collect();
            mix.active_notes = ch_map.into_iter().map(|ch| (ch, [None; 8])).collect();
        }

        if let Ok(mut s) = shared_arc.lock() {
            s.is_playing = true;
            s.current_plain_space = start_plain;
            s.current_bar = song_clone.bar_number_for_plain(start_plain);
            s.current_bpm = song_clone.initial_tempo.max(30);
        }

        let handle = thread::spawn(move || {
            run_playback_loop(
                song_clone,
                start_plain,
                current_track_only,
                ignore_repeats,
                enable_bank,
                metro_arc,
                live_mix_arc,
                conn_arc,
                shared_arc,
                stop_arc,
            );
        });
        self.play_thread = Some(handle);
        Ok(())
    }
}

impl Drop for MidiEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A repeat of a played note, waiting for its moment (Delay track effect).
struct Echo {
    rt_idx: usize,
    id: u64,
    ch: u8,
    note: u8,
    /// `Some((velocity, bank, program))` starts the repeat, `None` ends it.
    start: Option<(u8, u8, u8)>,
}

/// A controller change on its way to a repeat channel, one delay after the original.
struct EchoControl {
    rt_idx: usize,
    order: u64,
    msg: [u8; 3],
}

/// Per-track Delay state during playback.
struct EchoState {
    /// Channels reserved for this track's repeats; empty when they share its own channel.
    own: Vec<u8>,
    fx: Option<DelayFx>,
    bank: u8,
    program: u8,
    pan: u8,
    /// Program last sent to each own channel.
    sent: Vec<Option<(u8, u8)>>,
    /// Repeats planned for the note held on each string: (id, repeat, note).
    held: [Vec<(u64, Repeat, u8)>; 8],
    sounding: BTreeMap<(u8, u8), BTreeSet<u64>>,
    /// Each repeat has its own channel because the track bends.
    separate: bool,
    /// The last delay that was on; its repeats may still be sounding after it is turned off.
    timing: Option<DelayFx>,
    next_order: u64,
    /// Order of the last change applied per (status, controller), so late ones are dropped.
    applied: BTreeMap<(u8, u8), u64>,
}

impl EchoState {
    fn channel(&self, slot: usize, track_ch: u8) -> u8 {
        self.own.get(slot).copied().unwrap_or(track_ch)
    }

    fn set_fx(&mut self, fx: DelayFx) {
        self.fx = Some(fx);
        if fx.is_on() {
            self.timing = Some(fx);
        }
    }

    /// Queues a controller change for each repeat channel, as late as its repeat.
    fn mirror(
        &mut self,
        queue: &mut BTreeMap<i64, Vec<EchoControl>>,
        rt_idx: usize,
        tick: i64,
        bpm: f64,
        msg: [u8; 3],
    ) {
        for (slot, &ch) in self.own.iter().enumerate() {
            let offset = self.timing.map_or(0, |fx| fx.offset(slot + 1, bpm, TICKS_PER_SPACE));
            self.next_order += 1;
            queue.entry(tick + offset).or_default().push(EchoControl {
                rt_idx,
                order: self.next_order,
                msg: [(msg[0] & 0xF0) | ch, msg[1], msg[2]],
            });
        }
    }

    /// Whether a queued change is still the newest of its kind.
    fn accept(&mut self, c: &EchoControl) -> bool {
        let controller = if c.msg[0] & 0xF0 == 0xB0 { c.msg[1] } else { 0 };
        let last = self.applied.entry((c.msg[0], controller)).or_default();
        let newest = c.order > *last;
        if newest {
            *last = c.order;
        }
        newest
    }

    fn send_pan(&self, conn: &Arc<Mutex<Option<ActiveOutput>>>) {
        for (slot, &ch) in self.own.iter().enumerate() {
            let pan = self.fx.map_or(self.pan, |fx| fx.pan_for(slot, self.own.len(), self.pan));
            MidiEngine::send_raw(conn, &[0xB0 | ch, 0x0A, pan]);
        }
    }

    /// The held note on `string` ended at `tick`: end its repeats the same time later.
    fn release(&mut self, queue: &mut BTreeMap<i64, Vec<Echo>>, rt_idx: usize, track_ch: u8, string: usize, tick: i64) {
        for (id, r, note) in std::mem::take(&mut self.held[string]) {
            let ch = self.channel(r.slot, track_ch);
            queue
                .entry(tick + r.offset)
                .or_default()
                .push(Echo { rt_idx, id, ch, note, start: None });
        }
    }

    fn silence(&mut self, conn: &Arc<Mutex<Option<ActiveOutput>>>) {
        for (ch, note) in std::mem::take(&mut self.sounding).into_keys() {
            MidiEngine::send_raw(conn, &[0x80 | ch, note, 0]);
        }
    }
}

#[derive(Default)]
struct TimelineMoment {
    playhead: Option<(usize, usize)>,
    bpm_changes: Vec<u16>,
    metronome_beat_is_first: Option<bool>,
    metronome_off: bool,
    ext_cc_events: Vec<(u8, u8, u8)>, // (channel, cc_number, value)
    track_spaces: Vec<(usize, usize)>, // (rt_idx, sp_idx)
}

#[allow(clippy::too_many_arguments)]
fn run_playback_loop(
    song: Song,
    start_plain: usize,
    current_track_only: Option<usize>,
    ignore_repeats: bool,
    enable_bank: bool,
    metro_cfg: Arc<Mutex<LiveMetronomeConfig>>,
    live_mix: Arc<Mutex<LiveTrackMix>>,
    conn: Arc<Mutex<Option<ActiveOutput>>>,
    shared: Arc<Mutex<PlaybackShared>>,
    stop_flag: Arc<AtomicBool>,
) {
    let channel_map = song.compute_midi_channel_map();
    let echo_channels = crate::delay::echo_channels(&song, &channel_map);
    let seq = song.build_plain_playback_spaces(ignore_repeats);
    let start_seq_idx = seq.iter().position(|&sp| sp >= start_plain).unwrap_or(0);

    let active_tracks: Vec<usize> = (0..song.tracks.len())
        .filter(|&ti| current_track_only.is_none_or(|only| only == ti))
        .collect();

    // Precompute exact fractional plain-bucket mappings for ALL tracks (so even muted tracks' Tempo FX apply)
    let all_track_buckets: Vec<BTreeMap<usize, Vec<(usize, f64)>>> = song
        .tracks
        .iter()
        .map(|tr| {
            let mut map: BTreeMap<usize, Vec<(usize, f64)>> = BTreeMap::new();
            for (sp_idx, (plain_start, _factor)) in tr.space_plain_positions().into_iter().enumerate() {
                let bucket = (plain_start + 1e-6).floor() as usize;
                let frac = (plain_start - (bucket as f64)).clamp(0.0, 0.999_999);
                map.entry(bucket).or_default().push((sp_idx, frac));
            }
            map
        })
        .collect();

    struct TrackRuntime {
        ti: usize,
        ch: u8,
        dont_let_ring: bool,
        cur_vel: u8,
        base_offsets: [i16; 8],
        currently_playing_midi: [Option<u8>; 8],
        echo: EchoState,
    }

    // 1. Chronological catch-up scan over `seq[0..start_seq_idx]` so EVERY prior Tempo and Track Effect is active!
    let mut cur_bpm = song.effective_initial_bpm();
    for &plain_sp in &seq[..start_seq_idx] {
        // Collect any Tempo FX within this plain space across ALL tracks sorted by fractional offset
        let mut tempo_hits: Vec<(f64, u16)> = Vec::new();
        for (ti, tr) in song.tracks.iter().enumerate() {
            if let Some(entries) = all_track_buckets[ti].get(&plain_sp) {
                for &(sp_idx, frac) in entries {
                    if let Some(effs) = tr.track_effects.get(&sp_idx) {
                        for e in effs {
                            if e.id == track_fx::TEMPO {
                                tempo_hits.push((frac, e.value.clamp(30, 500)));
                            }
                        }
                    }
                }
            }
        }
        tempo_hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, bpm) in tempo_hits {
            cur_bpm = bpm as f64;
        }
    }

    let mut runtimes = Vec::new();
    for &ti in &active_tracks {
        let tr = &song.tracks[ti];
        let ch = channel_map[ti];

        let mut cur_vel = tr.volume.min(127);
        let mut dont_let_ring = tr.dont_let_ring;
        let mut program = tr.clean_program & 0x7F;
        let mut bank = tr.midi_bank & 0x7F;
        let mut pan = tr.pan & 0x7F;
        let mut reverb = tr.reverb & 0x7F;
        let mut chorus = tr.chorus & 0x7F;
        let mut modulation = tr.modulation & 0x7F;
        let mut pitch_bend = tr.pitch_bend;

        let mut cur_cc7 = tr.initial_cc7.unwrap_or(127).min(127);
        let mut cur_cc11 = tr.initial_cc11.unwrap_or(127).min(127);

        let mut delay_fx: Option<DelayFx> = None;

        // Scan chronological playback history up to `start_seq_idx`
        for &plain_sp in &seq[..start_seq_idx] {
            if let Some(entries) = all_track_buckets[ti].get(&plain_sp) {
                for &(sp_idx, _) in entries {
                    if let Some(&v) = tr.ext_cc7.get(&sp_idx) {
                        cur_cc7 = v.min(127);
                    }
                    if let Some(&v) = tr.ext_cc11.get(&sp_idx) {
                        cur_cc11 = v.min(127);
                    }
                    if let Some(&d) = tr.ext_delay.get(&sp_idx) {
                        delay_fx = Some(d);
                    }
                    if let Some(effs) = tr.track_effects.get(&sp_idx) {
                        for e in effs {
                            match e.id {
                                track_fx::VOLUME => cur_vel = (e.value & 0x7F) as u8,
                                track_fx::INSTRUMENT => {
                                    dont_let_ring = (e.value & 0x80) != 0;
                                    if (e.value & 0x8000) != 0 {
                                        bank = ((e.value >> 8) & 0x7F) as u8;
                                    }
                                    program = (e.value & 0x7F) as u8;
                                }
                                track_fx::PAN => pan = (e.value & 0x7F) as u8,
                                track_fx::REVERB => reverb = (e.value & 0x7F) as u8,
                                track_fx::CHORUS => chorus = (e.value & 0x7F) as u8,
                                track_fx::MODULATION => modulation = (e.value & 0x7F) as u8,
                                track_fx::PITCH_BEND => pitch_bend = e.value as i16,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }

        // Transmit caught-up MIDI channel setup before playback begins (repeat channels match the track's)
        let echo = EchoState {
            own: echo_channels[ti].clone(),
            fx: delay_fx,
            bank: if enable_bank { bank } else { 0 },
            program,
            pan,
            sent: vec![None; echo_channels[ti].len()],
            held: Default::default(),
            sounding: BTreeMap::new(),
            separate: crate::delay::needs_separate_channels(tr),
            timing: delay_fx.filter(|fx| fx.is_on()),
            next_order: 0,
            applied: BTreeMap::new(),
        };
        for ch in std::iter::once(ch).chain(echo.own.iter().copied()) {
            if enable_bank && bank != 0 {
                MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x00, bank]);
            }
            MidiEngine::send_raw(&conn, &[0xC0 | ch, program]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x07, cur_cc7]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x0B, cur_cc11]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x0A, pan]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x5B, reverb]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x5D, chorus]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x01, modulation]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x65, 0]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x64, 0]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x06, 24]);
            MidiEngine::send_raw(&conn, &[0xB0 | ch, 0x26, 0]);
            let pb = (((pitch_bend as i32 + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
            MidiEngine::send_raw(&conn, &[0xE0 | ch, (pb & 0x7F) as u8, ((pb >> 7) & 0x7F) as u8]);
        }
        echo.send_pan(&conn);

        let str_limit = (tr.string_count as usize).min(8);
        let mut base_offsets = [0i16; 8];
        for s in 0..str_limit {
            let base = if song.version_number >= 0x6b {
                OPEN_STRING_TO_MIDI_NOTE[s]
            } else {
                OPEN_STRING_TO_MIDI_NOTE_LE6A.get(s).copied().unwrap_or(0)
            };
            base_offsets[s] = -0x80 + (tr.tuning[s] as i16) + (tr.transpose_half_steps as i16) + base;
        }

        runtimes.push(TrackRuntime {
            ti,
            ch,
            dont_let_ring,
            cur_vel,
            base_offsets,
            currently_playing_midi: [None; 8],
            echo,
        });
    }

    // Ensure MIDI channel 10 (index 9) is unmuted & ready for metronome even when no active track uses Ch 10
    // (Never alter Bank Select CC0 here so any song/kit bank setup stays untouched)
    if !runtimes.iter().any(|r| r.ch == 9) {
        MidiEngine::send_raw(&conn, &[0xB9, 0x07, 127]);
        MidiEngine::send_raw(&conn, &[0xB9, 0x0B, 127]);
        MidiEngine::send_raw(&conn, &[0xB9, 0x0A, 64]);
    }

    // 2. Build high-resolution 48-ticks/space timeline across `seq[start_seq_idx..]`
    // Handles both integer plain beats/bars AND arbitrary fractional ATR subdivisions!
    let sorted_bars = song.sorted_bar_starts();
    let mut timeline: BTreeMap<i64, TimelineMoment> = BTreeMap::new();

    for (rel_idx, &plain_sp) in seq[start_seq_idx..].iter().enumerate() {
        let base_tick = (rel_idx as i64) * (TICKS_PER_SPACE as i64);
        let bar_idx = sorted_bars.iter().rposition(|&b| b <= plain_sp).unwrap_or(0);
        let bar_start = sorted_bars.get(bar_idx).copied().unwrap_or(0);
        let pos_in_bar = plain_sp.saturating_sub(bar_start);

        let base_moment = timeline.entry(base_tick).or_default();
        base_moment.playhead = Some((plain_sp, bar_idx + 1));

        if pos_in_bar % 4 == 0 {
            base_moment.metronome_beat_is_first = Some(pos_in_bar == 0);
            timeline.entry(base_tick + 12).or_default().metronome_off = true;
        }

        // Tempo FX across ALL tracks (including muted tracks) at exact ATR fractional ticks
        for (ti, tr) in song.tracks.iter().enumerate() {
            if let Some(entries) = all_track_buckets[ti].get(&plain_sp) {
                for &(sp_idx, frac) in entries {
                    let ev_tick = base_tick + (frac * TICKS_PER_SPACE).round() as i64;
                    if let Some(effs) = tr.track_effects.get(&sp_idx) {
                        for e in effs {
                            if e.id == track_fx::TEMPO {
                                timeline
                                    .entry(ev_tick)
                                    .or_default()
                                    .bpm_changes
                                    .push(e.value.clamp(30, 500));
                            }
                        }
                    }
                }
            }
        }

        // Active track spaces and extended CC7/CC11 events at exact ATR fractional ticks
        for (rt_idx, rt) in runtimes.iter().enumerate() {
            let tr = &song.tracks[rt.ti];
            if let Some(entries) = all_track_buckets[rt.ti].get(&plain_sp) {
                for &(sp_idx, frac) in entries {
                    let ev_tick = base_tick + (frac * TICKS_PER_SPACE).round() as i64;
                    let moment = timeline.entry(ev_tick).or_default();
                    if let Some(&v) = tr.ext_cc7.get(&sp_idx) {
                        moment.ext_cc_events.push((rt.ch, 0x07, v.min(127)));
                    }
                    if let Some(&v) = tr.ext_cc11.get(&sp_idx) {
                        moment.ext_cc_events.push((rt.ch, 0x0B, v.min(127)));
                    }
                    moment.track_spaces.push((rt_idx, sp_idx));
                }
            }
        }
    }

    // Add final end tick after the last plain space so final notes ring cleanly
    let end_tick = ((seq.len().saturating_sub(start_seq_idx)) as i64) * (TICKS_PER_SPACE as i64);
    timeline.entry(end_tick).or_default();

    // 3. Execute timeline with deadline accuracy
    let mut prev_tick = 0i64;
    let mut next_deadline = Instant::now();
    let mut active_metro_note: Option<u8> = None;

    // Repeats are queued as notes are played, so they can run on past the last space.
    let mut echoes: BTreeMap<i64, Vec<Echo>> = BTreeMap::new();
    let mut echo_controls: BTreeMap<i64, Vec<EchoControl>> = BTreeMap::new();
    let mut next_echo_id = 0u64;

    loop {
        if timeline.is_empty() && echoes.is_empty() {
            break;
        }
        let next = [timeline.keys().next(), echoes.keys().next(), echo_controls.keys().next()];
        let Some(tick) = next.into_iter().flatten().min().copied() else { break };
        let moment = timeline.remove(&tick).unwrap_or_default();
        let (echo_ons, echo_offs): (Vec<Echo>, Vec<Echo>) =
            echoes.remove(&tick).unwrap_or_default().into_iter().partition(|e| e.start.is_some());
        if stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let delta_ticks = tick - prev_tick;
        if delta_ticks > 0 {
            let sec_per_tick = 60.0 / cur_bpm / 4.0 / TICKS_PER_SPACE;
            next_deadline += Duration::from_secs_f64((delta_ticks as f64) * sec_per_tick);
            loop {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let now = Instant::now();
                if now >= next_deadline {
                    break;
                }
                let rem = next_deadline.saturating_duration_since(now);
                thread::sleep(rem.min(Duration::from_millis(8)));
            }
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
        }
        prev_tick = tick;

        for &bpm in &moment.bpm_changes {
            cur_bpm = bpm as f64;
        }

        if let Some((plain_sp, bar_num)) = moment.playhead {
            if let Ok(mut s) = shared.lock() {
                s.is_playing = true;
                s.current_plain_space = plain_sp;
                s.current_bar = bar_num;
                s.current_bpm = cur_bpm.round() as u16;
            }
        } else if !moment.bpm_changes.is_empty() {
            if let Ok(mut s) = shared.lock() {
                s.current_bpm = cur_bpm.round() as u16;
            }
        }

        for e in echo_offs {
            let rt = &mut runtimes[e.rt_idx];
            let Some(ids) = rt.echo.sounding.get_mut(&(e.ch, e.note)) else { continue };
            // A note-off ends every copy of the pitch, so send it for the last one only.
            if ids.remove(&e.id) && ids.is_empty() {
                rt.echo.sounding.remove(&(e.ch, e.note));
                let original_held = e.ch == rt.ch && rt.currently_playing_midi.contains(&Some(e.note));
                if !original_held {
                    MidiEngine::send_raw(&conn, &[0x80 | e.ch, e.note, 0]);
                }
            }
        }

        for c in echo_controls.remove(&tick).unwrap_or_default() {
            if runtimes[c.rt_idx].echo.accept(&c) {
                MidiEngine::send_raw(&conn, &c.msg);
            }
        }

        for &(ch, cc_num, val) in &moment.ext_cc_events {
            MidiEngine::send_raw(&conn, &[0xB0 | ch, cc_num, val]);
        }

        if moment.metronome_off {
            if let Some(note) = active_metro_note.take() {
                MidiEngine::send_raw(&conn, &[0x89, note, 0]);
            }
        }

        if let Some(is_beat_one) = moment.metronome_beat_is_first {
            let cfg = metro_cfg.lock().map(|c| *c).unwrap_or_default();
            if cfg.enabled && cfg.volume > 0 {
                if let Some(prev_note) = active_metro_note.take() {
                    MidiEngine::send_raw(&conn, &[0x89, prev_note, 0]);
                }
                let vel = if is_beat_one && cfg.accent_first {
                    ((cfg.volume as f32) * 1.25).round().clamp(1.0, 127.0) as u8
                } else {
                    cfg.volume.clamp(1, 127)
                };
                let drum_note = cfg.drum & 0x7F;
                MidiEngine::send_raw(&conn, &[0x99, drum_note, vel]);
                active_metro_note = Some(drum_note);
            }
        }

        for (rt_idx, sp_idx) in moment.track_spaces {
            let rt = &mut runtimes[rt_idx];
            let tr = &song.tracks[rt.ti];
            let str_limit = (tr.string_count as usize).min(8);
            let Some(space) = tr.spaces.get(sp_idx) else { continue };

            if let Some(&d) = tr.ext_delay.get(&sp_idx) {
                rt.echo.set_fx(d);
                rt.echo.send_pan(&conn);
            }
            for (cc, events) in [(0x07, &tr.ext_cc7), (0x0B, &tr.ext_cc11)] {
                if let Some(&v) = events.get(&sp_idx) {
                    rt.echo.mirror(&mut echo_controls, rt_idx, tick, cur_bpm, [0xB0, cc, v.min(127)]);
                }
            }

            if let Some(effs) = tr.track_effects.get(&sp_idx) {
                for e in effs {
                    match e.id {
                        track_fx::VOLUME => rt.cur_vel = (e.value & 0x7F) as u8,
                        track_fx::INSTRUMENT => {
                            rt.dont_let_ring = (e.value & 0x80) != 0;
                            rt.echo.program = (e.value & 0x7F) as u8;
                            if enable_bank && (e.value & 0x8000) != 0 {
                                rt.echo.bank = ((e.value >> 8) & 0x7F) as u8;
                                MidiEngine::send_raw(&conn, &[0xB0 | rt.ch, 0x00, ((e.value >> 8) & 0x7F) as u8]);
                            }
                            MidiEngine::send_raw(&conn, &[0xC0 | rt.ch, (e.value & 0x7F) as u8]);
                        }
                        track_fx::PAN => {
                            rt.echo.pan = (e.value & 0x7F) as u8;
                            MidiEngine::send_raw(&conn, &[0xB0 | rt.ch, 0x0A, rt.echo.pan]);
                            rt.echo.send_pan(&conn);
                        }
                        track_fx::REVERB => {
                            let msg = [0xB0 | rt.ch, 0x5B, (e.value & 0x7F) as u8];
                            MidiEngine::send_raw(&conn, &msg);
                            rt.echo.mirror(&mut echo_controls, rt_idx, tick, cur_bpm, msg);
                        }
                        track_fx::CHORUS => {
                            let msg = [0xB0 | rt.ch, 0x5D, (e.value & 0x7F) as u8];
                            MidiEngine::send_raw(&conn, &msg);
                            rt.echo.mirror(&mut echo_controls, rt_idx, tick, cur_bpm, msg);
                        }
                        track_fx::MODULATION => {
                            let msg = [0xB0 | rt.ch, 0x01, (e.value & 0x7F) as u8];
                            MidiEngine::send_raw(&conn, &msg);
                            rt.echo.mirror(&mut echo_controls, rt_idx, tick, cur_bpm, msg);
                        }
                        track_fx::PITCH_BEND => {
                            let signed = e.value as i16 as i32;
                            let p = (((signed + 2400) * 16383) / 4800).clamp(0, 16383) as u16;
                            let msg = [0xE0 | rt.ch, (p & 0x7F) as u8, ((p >> 7) & 0x7F) as u8];
                            MidiEngine::send_raw(&conn, &msg);
                            rt.echo.mirror(&mut echo_controls, rt_idx, tick, cur_bpm, msg);
                        }
                        _ => {}
                    }
                }
            }

            let is_silenced = live_mix
                .lock()
                .ok()
                .and_then(|mix| mix.silenced.get(rt.ti).copied())
                .unwrap_or(false);

            if is_silenced {
                rt.echo.held = Default::default();
                rt.echo.silence(&conn);
                for s in 0..str_limit {
                    if let Some(midi_note) = rt.currently_playing_midi[s].take() {
                        MidiEngine::send_raw(&conn, &[0x80 | rt.ch, midi_note, 0]);
                    }
                }
                if let Ok(mut mix) = live_mix.lock() {
                    if let Some((_, active)) = mix.active_notes.get_mut(rt.ti) {
                        *active = [None; 8];
                    }
                }
                continue;
            }

            let any_events = space.notes[..str_limit].iter().any(|&n| n != 0);
            if rt.dont_let_ring && any_events {
                for s in 0..str_limit {
                    rt.echo.release(&mut echoes, rt_idx, rt.ch, s, tick);
                    if let Some(midi_note) = rt.currently_playing_midi[s].take() {
                        MidiEngine::send_raw(&conn, &[0x80 | rt.ch, midi_note, 0]);
                    }
                }
            } else {
                for s in 0..str_limit {
                    if space.notes[s] == 0 {
                        continue;
                    }
                    rt.echo.release(&mut echoes, rt_idx, rt.ch, s, tick);
                    if let Some(midi_note) = rt.currently_playing_midi[s].take() {
                        MidiEngine::send_raw(&conn, &[0x80 | rt.ch, midi_note, 0]);
                    }
                }
            }

            for s in 0..str_limit {
                let mut on = space.notes[s];
                if on == 0 || on == STOPPED_STRING {
                    continue;
                }
                let is_muted = on == MUTED_STRING;
                if is_muted {
                    on = 0x80;
                }
                let midi_note = (on as i16 + rt.base_offsets[s]).clamp(0, 127) as u8;
                let is_soft = space.effects[s] == 0x28;
                if rt.cur_vel == 0 {
                    rt.currently_playing_midi[s] = None;
                    continue;
                }
                let vel = if is_muted {
                    ((rt.cur_vel as f32 * 0.45).round() as u8).clamp(1, 127)
                } else if is_soft {
                    ((rt.cur_vel as f32 * 0.85).round() as u8).clamp(1, 127)
                } else {
                    rt.cur_vel
                };
                MidiEngine::send_raw(&conn, &[0x90 | rt.ch, midi_note, vel]);
                if let Some(fx) = rt.echo.fx {
                    for r in fx.repeats(vel, cur_bpm, TICKS_PER_SPACE, rt.echo.own.len(), rt.echo.separate) {
                        next_echo_id += 1;
                        echoes.entry(tick + r.offset).or_default().push(Echo {
                            rt_idx,
                            id: next_echo_id,
                            ch: rt.echo.channel(r.slot, rt.ch),
                            note: midi_note,
                            start: Some((r.velocity, rt.echo.bank, rt.echo.program)),
                        });
                        rt.echo.held[s].push((next_echo_id, r, midi_note));
                    }
                    if is_muted {
                        // A dead note is only a few ticks long, and so are its repeats.
                        rt.echo.release(&mut echoes, rt_idx, rt.ch, s, tick + 6);
                    }
                }
                if is_muted {
                    rt.currently_playing_midi[s] = None;
                    let conn_off = Arc::clone(&conn);
                    let ch_off = rt.ch;
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(28));
                        MidiEngine::send_raw(&conn_off, &[0x80 | ch_off, midi_note, 0]);
                    });
                } else {
                    rt.currently_playing_midi[s] = Some(midi_note);
                }
            }

            if let Ok(mut mix) = live_mix.lock() {
                if let Some((_, active)) = mix.active_notes.get_mut(rt.ti) {
                    *active = rt.currently_playing_midi;
                }
            }
        }

        if tick == end_tick {
            // The song is over: let go of held notes and play out any remaining repeats.
            for (rt_idx, rt) in runtimes.iter_mut().enumerate() {
                for s in 0..8 {
                    rt.echo.release(&mut echoes, rt_idx, rt.ch, s, tick);
                    if let Some(midi_note) = rt.currently_playing_midi[s].take() {
                        MidiEngine::send_raw(&conn, &[0x80 | rt.ch, midi_note, 0]);
                    }
                }
            }
        }

        for e in echo_ons {
            let Some((vel, bank, program)) = e.start else { continue };
            let rt = &mut runtimes[e.rt_idx];
            let silenced = live_mix
                .lock()
                .ok()
                .and_then(|mix| mix.silenced.get(rt.ti).copied())
                .unwrap_or(false);
            if silenced {
                continue;
            }
            // Repeats keep the instrument their note was played with.
            if let Some(slot) = rt.echo.own.iter().position(|c| *c == e.ch) {
                if rt.echo.sent[slot] != Some((bank, program)) {
                    rt.echo.sent[slot] = Some((bank, program));
                    if enable_bank {
                        MidiEngine::send_raw(&conn, &[0xB0 | e.ch, 0x00, bank]);
                    }
                    MidiEngine::send_raw(&conn, &[0xC0 | e.ch, program]);
                }
            }
            MidiEngine::send_raw(&conn, &[0x90 | e.ch, e.note, vel]);
            rt.echo.sounding.entry((e.ch, e.note)).or_default().insert(e.id);
        }
    }

    if let Ok(mut mix) = live_mix.lock() {
        for (_, active) in &mut mix.active_notes {
            *active = [None; 8];
        }
    }

    MidiEngine::send_all_notes_off(&conn);
    if let Ok(mut s) = shared.lock() {
        s.is_playing = false;
    }
}
