use crate::midi2tab::{
    build_bar_lines_from_smf, build_overflow_track, convert_smf_track_into_spaces,
    detect_non_ringing_track, retarget_clipboard_spaces, smf_initial_tempo, smf_ppq,
    smf_required_plain_spaces_for_tracks, ConversionStatus, MidiImportSettings,
    OverflowNoteGroup, SmfTrackInfo, MAX_RABIT_TRACKS,
};
use crate::model::{
    track_fx, AtrRatio, BarLine, InstrumentKind, Song, Track, TrackEffectChange, TrackSpace,
    CHORD_TEMPLATES, MUTED_STRING, SCALE_TEMPLATES,
};
use midly::Smf;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayWhileEditingMode {
    Off,
    CurrentTrack,
    AllTracks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeShape {
    Linear,
    Accel,
    Decel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorPos {
    pub track_idx: usize,
    pub space_idx: usize,
    /// -1 = top blank line text, 0..str_count-1 = visual string (0 = highest pitch string), str_count = bottom text
    pub visual_string: isize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionRange {
    pub track_idx: usize,
    pub start_space: usize,
    pub end_space: usize,
}

#[derive(Clone, Debug)]
pub struct ClipboardTrackSlice {
    pub spaces: Vec<TrackSpace>,
    pub track_effects: BTreeMap<usize, Vec<TrackEffectChange>>,
    pub ext_cc7: BTreeMap<usize, u8>,
    pub ext_cc11: BTreeMap<usize, u8>,
    pub ext_delay: BTreeMap<usize, crate::delay::DelayFx>,
    pub ext_titles: BTreeMap<usize, String>,
    pub ext_colors: BTreeMap<usize, String>,
    pub string_count: u8,
    pub tuning: [i8; 8],
    pub transpose_half_steps: i8,
    pub is_drum: bool,
}

#[derive(Clone, Debug)]
pub struct ClipboardData {
    pub all_tracks: bool,
    pub slices: Vec<ClipboardTrackSlice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PastePrep {
    Empty,
    Direct,
    MismatchPrompt,
}

#[derive(Clone, Debug)]
pub struct PasteResultSummary {
    pub status: ConversionStatus,
    pub out_of_bounds_count: usize,
    pub discarded_count: usize,
    pub details: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiImportDest {
    Nothing,
    ExistingTrack(usize),
    NewTrack(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiExistingPlacement {
    ReplaceFromStart,
    InsertAtCursor,
}

#[derive(Clone, Debug)]
pub struct MidiImportMapping {
    pub info: SmfTrackInfo,
    pub dest: MidiImportDest,
    pub import_fx: bool,
}

#[derive(Clone, Debug)]
pub struct MidiImportSummary {
    pub status: ConversionStatus,
    pub imported_count: usize,
    pub out_of_bounds_count: usize,
    pub discarded_count: usize,
    pub details: Vec<String>,
}

pub struct EditorState {
    pub song: Song,
    pub file_path: Option<PathBuf>,
    pub dirty: bool,
    pub undo_stack: Vec<Song>,
    pub redo_stack: Vec<Song>,
    pub cursor: CursorPos,
    pub selection_anchor: Option<(usize, usize)>,
    pub selection: Option<SelectionRange>,
    pub select_all_tracks: bool,
    pub clipboard: Option<ClipboardData>,
    pub digit_session: Option<(usize, usize, isize)>,
    pub last_track_fx_id: Option<u16>,
    pub play_while_editing: PlayWhileEditingMode,
    pub ignore_repeats_on_playback: bool,
    pub status_notice: Option<String>,
    pub song_revision: u64,
    next_uid: u64,
}

impl Default for EditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorState {
    pub fn new() -> Self {
        let song = Song::blank(16, 8);
        let next_uid = song.tracks.iter().map(|t| t.uid).max().unwrap_or(0) + 1;
        Self {
            song,
            file_path: None,
            dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            cursor: CursorPos {
                track_idx: 0,
                space_idx: 0,
                visual_string: 2,
            },
            selection_anchor: None,
            selection: None,
            select_all_tracks: false,
            clipboard: None,
            digit_session: None,
            last_track_fx_id: Some(track_fx::VOLUME),
            play_while_editing: PlayWhileEditingMode::CurrentTrack,
            ignore_repeats_on_playback: false,
            status_notice: None,
            song_revision: 1,
            next_uid,
        }
    }

    pub fn has_copyable_content(&self) -> bool {
        if self.selection.is_some() {
            return true;
        }
        let Some(tr) = self.current_track() else {
            return false;
        };
        let Some(sp) = tr.spaces.get(self.cursor.space_idx) else {
            return false;
        };
        sp.notes.iter().any(|&n| n != 0)
            || sp.effects.iter().any(|&e| e != 0)
            || sp.top_text.is_some()
            || sp.bottom_text.is_some()
            || tr.track_effects.contains_key(&self.cursor.space_idx)
    }

    pub fn has_valid_clipboard(&self) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|c| !c.slices.is_empty() && c.slices.iter().any(|s| !s.spaces.is_empty()))
    }

    pub fn visual_to_logical(tr: &Track, visual_string: isize) -> usize {
        let count = tr.string_count as isize;
        let clamped = visual_string.clamp(0, (count - 1).max(0));
        ((count - 1) - clamped) as usize
    }

    pub fn logical_to_visual(tr: &Track, logical_string: usize) -> isize {
        (tr.string_count as isize - 1) - (logical_string as isize)
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.song.tracks.get(self.cursor.track_idx)
    }

    pub fn current_track_mut(&mut self) -> Option<&mut Track> {
        self.song.tracks.get_mut(self.cursor.track_idx)
    }

    pub fn push_undo(&mut self) {
        self.undo_stack.push(self.song.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.dirty = true;
        self.song_revision = self.song_revision.wrapping_add(1);
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            self.status_notice = Some("Nothing to undo.".to_string());
            return false;
        };
        self.redo_stack.push(self.song.clone());
        self.song = prev;
        self.clamp_cursor();
        self.selection = None;
        self.selection_anchor = None;
        self.digit_session = None;
        self.dirty = true;
        self.song_revision = self.song_revision.wrapping_add(1);
        self.status_notice = Some("Undid last edit.".to_string());
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            self.status_notice = Some("Nothing to redo.".to_string());
            return false;
        };
        self.undo_stack.push(self.song.clone());
        self.song = next;
        self.clamp_cursor();
        self.selection = None;
        self.selection_anchor = None;
        self.digit_session = None;
        self.dirty = true;
        self.song_revision = self.song_revision.wrapping_add(1);
        self.status_notice = Some("Redid edit.".to_string());
        true
    }

    pub fn load_song(&mut self, song: Song, path: Option<PathBuf>) {
        self.song = song;
        self.file_path = path;
        self.dirty = false;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.next_uid = self.song.tracks.iter().map(|t| t.uid).max().unwrap_or(0) + 1;
        self.cursor = CursorPos {
            track_idx: 0,
            space_idx: 0,
            visual_string: 0,
        };
        self.selection = None;
        self.selection_anchor = None;
        self.digit_session = None;
        self.song_revision = self.song_revision.wrapping_add(1);
        self.clamp_cursor();
    }

    pub fn new_blank_song(&mut self, spaces_per_bar: usize, num_bars: usize, tempo: u16) {
        let mut s = Song::blank(spaces_per_bar.clamp(4, 64), num_bars.clamp(1, 256));
        s.initial_tempo = tempo.clamp(30, 500);
        self.load_song(s, None);
        self.status_notice = Some("Created new song.".to_string());
    }

    pub fn clamp_cursor(&mut self) {
        if self.song.tracks.is_empty() {
            self.cursor = CursorPos {
                track_idx: 0,
                space_idx: 0,
                visual_string: 0,
            };
            return;
        }
        self.cursor.track_idx = self.cursor.track_idx.min(self.song.tracks.len() - 1);
        let tr = &self.song.tracks[self.cursor.track_idx];
        let max_sp = tr.spaces.len().saturating_sub(1);
        self.cursor.space_idx = self.cursor.space_idx.min(max_sp);
        let min_v = if tr.show_top_line_text && !tr.ui_hide_text { -1 } else { 0 };
        let max_v = if tr.show_bottom_line_text && !tr.ui_hide_text {
            tr.string_count as isize
        } else {
            (tr.string_count as isize - 1).max(0)
        };
        self.cursor.visual_string = self.cursor.visual_string.clamp(min_v, max_v);
    }

    pub fn set_cursor(&mut self, track_idx: usize, space_idx: usize, visual_string: isize) {
        self.cursor = CursorPos {
            track_idx,
            space_idx,
            visual_string,
        };
        self.clamp_cursor();
        self.digit_session = None;
    }

    pub fn move_cursor_spaces(&mut self, delta: isize, extend_selection: bool) {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        let old_sp = self.cursor.space_idx;
        let max_sp = tr.spaces.len().saturating_sub(1) as isize;
        let next_sp = (old_sp as isize + delta).clamp(0, max_sp) as usize;
        if extend_selection {
            let anchor = self.selection_anchor.unwrap_or((self.cursor.track_idx, old_sp));
            self.selection_anchor = Some(anchor);
            self.selection = Some(SelectionRange {
                track_idx: self.cursor.track_idx,
                start_space: anchor.1.min(next_sp),
                end_space: anchor.1.max(next_sp),
            });
        } else {
            self.selection = None;
            self.selection_anchor = None;
        }
        self.cursor.space_idx = next_sp;
        self.digit_session = None;
    }

    pub fn move_cursor_string(&mut self, delta: isize) {
        self.cursor.visual_string += delta;
        self.clamp_cursor();
        self.digit_session = None;
    }

    pub fn move_cursor_bar(&mut self, delta: isize, extend_selection: bool) {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        let cur_plain = tr.track_space_to_plain(self.cursor.space_idx);
        let bars = self.song.sorted_bar_starts();
        if bars.is_empty() {
            return;
        }
        let cur_bar_idx = bars.iter().rposition(|&b| b <= cur_plain).unwrap_or(0);
        let next_bar_idx = if delta < 0 && cur_plain > bars[cur_bar_idx] {
            cur_bar_idx
        } else {
            (cur_bar_idx as isize + delta).clamp(0, bars.len() as isize - 1) as usize
        };
        let next_sp = tr.plain_to_track_space(bars[next_bar_idx]);
        let old_sp = self.cursor.space_idx;
        if extend_selection {
            let anchor = self.selection_anchor.unwrap_or((self.cursor.track_idx, old_sp));
            self.selection_anchor = Some(anchor);
            self.selection = Some(SelectionRange {
                track_idx: self.cursor.track_idx,
                start_space: anchor.1.min(next_sp),
                end_space: anchor.1.max(next_sp),
            });
        } else {
            self.selection = None;
            self.selection_anchor = None;
        }
        self.cursor.space_idx = next_sp;
        self.digit_session = None;
    }

    pub fn move_cursor_track(&mut self, delta: isize, extend_selection: bool) {
        if delta == 0 || self.song.tracks.is_empty() {
            return;
        }
        let old_ti = self.cursor.track_idx.min(self.song.tracks.len() - 1);
        let old_sp = self.cursor.space_idx;
        let next_ti = (old_ti as isize + delta)
            .clamp(0, (self.song.tracks.len() as isize - 1).max(0)) as usize;
        if next_ti == old_ti {
            if extend_selection && self.selection.is_some() && !self.select_all_tracks {
                self.select_all_tracks = true;
                self.status_notice = Some("Selection Mode: All Tracks".to_string());
            }
            return;
        }
        let cur_plain = self.song.tracks[old_ti].track_space_to_plain(old_sp);
        let next_sp = self.song.tracks[next_ti].plain_to_track_space(cur_plain);
        if extend_selection {
            let anchor = self.selection_anchor.unwrap_or((old_ti, old_sp));
            let anchor_plain = self
                .song
                .tracks
                .get(anchor.0)
                .map_or(0, |t| t.track_space_to_plain(anchor.1));
            let anchor_on_next = self.song.tracks[next_ti].plain_to_track_space(anchor_plain);
            self.selection_anchor = Some((next_ti, anchor_on_next));
            self.selection = Some(SelectionRange {
                track_idx: next_ti,
                start_space: anchor_on_next.min(next_sp),
                end_space: anchor_on_next.max(next_sp),
            });
            if !self.select_all_tracks {
                self.select_all_tracks = true;
                self.status_notice = Some("Selection Mode: All Tracks".to_string());
            }
        } else {
            self.selection = None;
            self.selection_anchor = None;
            self.select_all_tracks = false;
        }
        self.cursor.track_idx = next_ti;
        self.cursor.space_idx = next_sp;
        self.clamp_cursor();
        self.digit_session = None;
    }

    pub fn move_cursor_staff_break(&mut self, delta: isize, extend_selection: bool) {
        if delta == 0 {
            return;
        }
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        let cur_plain = tr.track_space_to_plain(self.cursor.space_idx);
        let breaks: Vec<usize> = self
            .song
            .bar_lines
            .iter()
            .filter(|(_, b)| b.is_double_bar)
            .map(|(&p, _)| p)
            .collect();
        let target_plain = if delta < 0 {
            breaks.iter().copied().rfind(|&p| p < cur_plain).unwrap_or(0)
        } else {
            let Some(tp) = breaks.iter().copied().find(|&p| p > cur_plain) else {
                return;
            };
            tp
        };
        let next_sp = tr.plain_to_track_space(target_plain);
        let old_sp = self.cursor.space_idx;
        if extend_selection {
            let anchor = self.selection_anchor.unwrap_or((self.cursor.track_idx, old_sp));
            self.selection_anchor = Some(anchor);
            self.selection = Some(SelectionRange {
                track_idx: self.cursor.track_idx,
                start_space: anchor.1.min(next_sp),
                end_space: anchor.1.max(next_sp),
            });
        } else {
            self.selection = None;
            self.selection_anchor = None;
        }
        self.cursor.space_idx = next_sp;
        self.digit_session = None;
    }

    pub fn move_cursor_song_edge(&mut self, to_end: bool, extend_selection: bool) {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        let next_sp = if to_end {
            tr.spaces
                .iter()
                .rposition(|sp| sp.notes.iter().any(|&n| n != 0))
                .unwrap_or_else(|| tr.spaces.len().saturating_sub(1))
        } else {
            0
        };
        let old_sp = self.cursor.space_idx;
        if extend_selection {
            let anchor = self.selection_anchor.unwrap_or((self.cursor.track_idx, old_sp));
            self.selection_anchor = Some(anchor);
            self.selection = Some(SelectionRange {
                track_idx: self.cursor.track_idx,
                start_space: anchor.1.min(next_sp),
                end_space: anchor.1.max(next_sp),
            });
        } else {
            self.selection = None;
            self.selection_anchor = None;
        }
        self.cursor.space_idx = next_sp;
        self.digit_session = None;
    }

    pub fn begin_drag_selection(&mut self, track_idx: usize, space_idx: usize, visual_string: isize) {
        self.cursor = CursorPos {
            track_idx,
            space_idx,
            visual_string,
        };
        self.clamp_cursor();
        let tr = self.cursor.track_idx;
        let sp = self.cursor.space_idx;
        self.selection_anchor = Some((tr, sp));
        self.select_all_tracks = false;
        self.selection = Some(SelectionRange {
            track_idx: tr,
            start_space: sp,
            end_space: sp,
        });
        self.digit_session = None;
    }

    pub fn update_drag_selection(&mut self, space_idx: usize, all_tracks: bool) {
        let Some((anchor_tr, anchor_sp)) = self.selection_anchor else { return };
        if anchor_tr != self.cursor.track_idx {
            return;
        }
        let max_sp = self.song.tracks[anchor_tr].spaces.len().saturating_sub(1);
        let clamped = space_idx.min(max_sp);
        self.cursor.space_idx = clamped;
        self.select_all_tracks = all_tracks;
        self.selection = Some(SelectionRange {
            track_idx: anchor_tr,
            start_space: anchor_sp.min(clamped),
            end_space: anchor_sp.max(clamped),
        });
    }

    pub fn enter_fret_digit(&mut self, digit: u8) -> bool {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        if self.cursor.visual_string < 0 || self.cursor.visual_string >= tr.string_count as isize {
            return false;
        }
        let logical = Self::visual_to_logical(tr, self.cursor.visual_string);
        let max_fret = tr.highest_note.clamp(1, 99);
        let cell_key = (self.cursor.track_idx, self.cursor.space_idx, self.cursor.visual_string);
        let cur_val = tr.spaces[self.cursor.space_idx].notes[logical];
        let existing_fret = if cur_val >= 0x80 {
            Some(cur_val - 0x80)
        } else {
            None
        };

        let in_digit_session = self.digit_session == Some(cell_key);
        let next_fret = if in_digit_session {
            if let Some(prev) = existing_fret {
                if prev > 0 && prev < 10 {
                    let combined = prev * 10 + digit;
                    if combined <= max_fret {
                        combined
                    } else {
                        digit
                    }
                } else {
                    digit
                }
            } else {
                digit
            }
        } else {
            digit
        };

        if next_fret > max_fret {
            self.status_notice = Some(format!(
                "Fret {next_fret} exceeds track highest note ({max_fret})."
            ));
            return false;
        }

        if !in_digit_session {
            self.push_undo();
        }
        self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].notes[logical] =
            0x80 + next_fret;
        self.digit_session = Some(cell_key);
        true
    }

    pub fn enter_muted_or_stopped(&mut self, code: u8) -> bool {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        if self.cursor.visual_string < 0 || self.cursor.visual_string >= tr.string_count as isize {
            return false;
        }
        let logical = Self::visual_to_logical(tr, self.cursor.visual_string);
        self.push_undo();
        self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].notes[logical] = code;
        self.digit_session = None;
        code == MUTED_STRING
    }

    pub fn enter_text_char(&mut self, ch: char) -> bool {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        let b = ch as u32;
        if !(32..=126).contains(&b) {
            return false;
        }
        let ascii = b as u8;
        if self.cursor.visual_string == -1 && tr.show_top_line_text && !tr.ui_hide_text {
            self.push_undo();
            let tr_mut = &mut self.song.tracks[self.cursor.track_idx];
            tr_mut.spaces[self.cursor.space_idx].top_text = Some(ascii);
            self.move_cursor_spaces(1, false);
            return true;
        }
        if self.cursor.visual_string == tr.string_count as isize
            && tr.show_bottom_line_text
            && !tr.ui_hide_text
        {
            self.push_undo();
            let tr_mut = &mut self.song.tracks[self.cursor.track_idx];
            tr_mut.spaces[self.cursor.space_idx].bottom_text = Some(ascii);
            self.move_cursor_spaces(1, false);
            return true;
        }
        false
    }

    /// TabIt-style Backspace: only deletes the preceding character when the cursor
    /// is on a visible top or bottom text row; does nothing on string rows.
    pub fn backspace_text_row(&mut self) {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        if self.cursor.visual_string == -1 && tr.show_top_line_text && !tr.ui_hide_text {
            if self.cursor.space_idx > 0 {
                self.move_cursor_spaces(-1, false);
            }
            self.push_undo();
            self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].top_text = None;
        } else if self.cursor.visual_string == tr.string_count as isize
            && tr.show_bottom_line_text
            && !tr.ui_hide_text
        {
            if self.cursor.space_idx > 0 {
                self.move_cursor_spaces(-1, false);
            }
            self.push_undo();
            self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].bottom_text = None;
        }
    }

    pub fn clear_at_cursor_or_selection(&mut self, is_backspace: bool) {
        if let Some(sel) = self.selection {
            self.push_undo();
            let tracks_to_clear: Vec<usize> = if self.select_all_tracks {
                (0..self.song.tracks.len()).collect()
            } else {
                vec![sel.track_idx]
            };
            let anchor_tr = &self.song.tracks[sel.track_idx];
            let p_start = anchor_tr.track_space_to_plain(sel.start_space);
            let p_end = anchor_tr.track_space_to_plain(sel.end_space);
            for ti in tracks_to_clear {
                let Some(tr) = self.song.tracks.get_mut(ti) else { continue };
                let s0 = if ti == sel.track_idx {
                    sel.start_space
                } else {
                    tr.plain_to_track_space(p_start)
                };
                let s1 = if ti == sel.track_idx {
                    sel.end_space
                } else {
                    tr.plain_to_track_space(p_end)
                }
                .min(tr.spaces.len().saturating_sub(1));
                if s0 > s1 || s1 >= tr.spaces.len() {
                    continue;
                }
                for sp in s0..=s1 {
                    tr.spaces[sp].notes = [0; 8];
                    tr.spaces[sp].effects = [0; 8];
                    tr.spaces[sp].top_text = None;
                    tr.spaces[sp].bottom_text = None;
                    tr.track_effects.remove(&sp);
                    tr.ext_cc7.remove(&sp);
                    tr.ext_cc11.remove(&sp);
                    tr.ext_delay.remove(&sp);
                    let plain = tr.track_space_to_plain(sp);
                    tr.ext_titles.remove(&plain);
                    tr.ext_colors.remove(&plain);
                }

                // Spacebar also silently reverts cleanly-aligned ATR slices to normal spaces
                if !is_backspace
                    && (s0..=s1).any(|sp| tr.spaces[sp].atr.is_some_and(|a| !a.is_normal()))
                {
                    let bounds = exact_plain_boundaries(&tr.spaces);
                    let (p0_n, p0_d) = bounds[s0];
                    let (p1_n, p1_d) = bounds[s1 + 1];
                    if p0_d == 1 && p1_d == 1 && p1_n > p0_n {
                        let restored_count = (p1_n - p0_n) as usize;
                        let old_len = s1 - s0 + 1;
                        let delta = restored_count as isize - old_len as isize;
                        tr.spaces
                            .splice(s0..=s1, vec![TrackSpace::default(); restored_count]);
                        if delta != 0 {
                            let mut next_fx = BTreeMap::new();
                            for (&sp, effs) in &tr.track_effects {
                                if sp < s0 {
                                    next_fx.insert(sp, effs.clone());
                                } else if sp > s1 {
                                    let moved = (sp as isize + delta).max(0) as usize;
                                    next_fx.insert(moved, effs.clone());
                                }
                            }
                            tr.track_effects = next_fx;
                            let mut next_cc7 = BTreeMap::new();
                            for (&sp, &val) in &tr.ext_cc7 {
                                if sp < s0 {
                                    next_cc7.insert(sp, val);
                                } else if sp > s1 {
                                    let moved = (sp as isize + delta).max(0) as usize;
                                    next_cc7.insert(moved, val);
                                }
                            }
                            tr.ext_cc7 = next_cc7;
                            let mut next_cc11 = BTreeMap::new();
                            for (&sp, &val) in &tr.ext_cc11 {
                                if sp < s0 {
                                    next_cc11.insert(sp, val);
                                } else if sp > s1 {
                                    let moved = (sp as isize + delta).max(0) as usize;
                                    next_cc11.insert(moved, val);
                                }
                            }
                            tr.ext_cc11 = next_cc11;
                            let mut next_delay = BTreeMap::new();
                            for (&sp, &val) in &tr.ext_delay {
                                if sp < s0 {
                                    next_delay.insert(sp, val);
                                } else if sp > s1 {
                                    let moved = (sp as isize + delta).max(0) as usize;
                                    next_delay.insert(moved, val);
                                }
                            }
                            tr.ext_delay = next_delay;
                        }
                    }
                }
            }
            self.selection = None;
            self.selection_anchor = None;
            self.clamp_cursor();
            return;
        }

        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        if self.cursor.visual_string == -1 {
            if is_backspace && self.cursor.space_idx > 0 {
                self.move_cursor_spaces(-1, false);
            }
            self.push_undo();
            self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].top_text = None;
            return;
        }
        if self.cursor.visual_string == tr.string_count as isize {
            if is_backspace && self.cursor.space_idx > 0 {
                self.move_cursor_spaces(-1, false);
            }
            self.push_undo();
            self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].bottom_text = None;
            return;
        }

        let logical = Self::visual_to_logical(tr, self.cursor.visual_string);
        self.push_undo();
        let sp = &mut self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx];
        let is_soft = sp.effects[logical] == 0x28;
        if sp.effects[logical] != 0 && sp.notes[logical] != 0 && (is_backspace || is_soft) {
            sp.effects[logical] = 0;
        } else {
            sp.notes[logical] = 0;
            sp.effects[logical] = 0;
        }
        self.digit_session = None;
    }

    pub fn clear_track_effects_at_cursor_or_selection(&mut self) {
        if let Some(sel) = self.selection {
            let tracks_to_clear: Vec<usize> = if self.select_all_tracks {
                (0..self.song.tracks.len()).collect()
            } else {
                vec![sel.track_idx]
            };
            let Some(anchor_tr) = self.song.tracks.get(sel.track_idx) else { return };
            let p_start = anchor_tr.track_space_to_plain(sel.start_space);
            let p_end = anchor_tr.track_space_to_plain(sel.end_space);

            let mut any_fx = false;
            for &ti in &tracks_to_clear {
                let Some(tr) = self.song.tracks.get(ti) else { continue };
                let s0 = if ti == sel.track_idx { sel.start_space } else { tr.plain_to_track_space(p_start) };
                let s1 = if ti == sel.track_idx { sel.end_space } else { tr.plain_to_track_space(p_end) }
                    .min(tr.spaces.len().saturating_sub(1));
                if (s0..=s1).any(|sp| {
                    let plain = tr.track_space_to_plain(sp);
                    let plain_anchor = (tr.plain_to_track_space(plain) == sp).then_some(plain);
                    tr.track_effects.contains_key(&sp) || tr.ext_has_any_event_at(sp, plain_anchor)
                }) {
                    any_fx = true;
                    break;
                }
            }
            if !any_fx {
                self.status_notice = Some("No track effects in selection.".to_string());
                return;
            }
            self.push_undo();
            for ti in tracks_to_clear {
                let Some(tr) = self.song.tracks.get_mut(ti) else { continue };
                let s0 = if ti == sel.track_idx { sel.start_space } else { tr.plain_to_track_space(p_start) };
                let s1 = if ti == sel.track_idx { sel.end_space } else { tr.plain_to_track_space(p_end) }
                    .min(tr.spaces.len().saturating_sub(1));
                for sp in s0..=s1 {
                    tr.track_effects.remove(&sp);
                    tr.ext_cc7.remove(&sp);
                    tr.ext_cc11.remove(&sp);
                    tr.ext_delay.remove(&sp);
                    let plain = tr.track_space_to_plain(sp);
                    if tr.plain_to_track_space(plain) == sp {
                        tr.ext_titles.remove(&plain);
                        tr.ext_colors.remove(&plain);
                    }
                }
            }
            self.status_notice = Some("Cleared track effects in selection.".to_string());
            return;
        }

        let ti = self.cursor.track_idx;
        let sp = self.cursor.space_idx;
        let (plain_at_cursor, plain_anchor) = self
            .song
            .tracks
            .get(ti)
            .map_or((0, None), |t| {
                let p = t.track_space_to_plain(sp);
                (p, (t.plain_to_track_space(p) == sp).then_some(p))
            });
        if self
            .song
            .tracks
            .get(ti)
            .is_some_and(|t| t.track_effects.contains_key(&sp) || t.ext_has_any_event_at(sp, plain_anchor))
        {
            self.push_undo();
            let tr = &mut self.song.tracks[ti];
            tr.track_effects.remove(&sp);
            tr.ext_cc7.remove(&sp);
            tr.ext_cc11.remove(&sp);
            tr.ext_delay.remove(&sp);
            if plain_anchor.is_some() {
                tr.ext_titles.remove(&plain_at_cursor);
                tr.ext_colors.remove(&plain_at_cursor);
            }
            self.status_notice = Some("Cleared track effects at cursor.".to_string());
        } else {
            self.status_notice = Some("No track effects at cursor.".to_string());
        }
    }

    pub fn toggle_string_effect(&mut self, code: u8) {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        if self.cursor.visual_string < 0 || self.cursor.visual_string >= tr.string_count as isize {
            return;
        }
        let logical = Self::visual_to_logical(tr, self.cursor.visual_string);
        self.push_undo();
        let cell = &mut self.song.tracks[self.cursor.track_idx].spaces[self.cursor.space_idx].effects[logical];
        *cell = if *cell == code { 0 } else { code };
    }

    pub fn toggle_track_stroke(&mut self, down: bool) {
        let ti = self.cursor.track_idx;
        let sp = self.cursor.space_idx;
        let Some(tr) = self.song.tracks.get(ti) else { return };
        if sp >= tr.spaces.len() {
            return;
        }
        let target_id = if down {
            track_fx::STROKE_DOWN
        } else {
            track_fx::STROKE_UP
        };
        let other_id = if down {
            track_fx::STROKE_UP
        } else {
            track_fx::STROKE_DOWN
        };
        self.push_undo();
        let list = self.song.tracks[ti].track_effects.entry(sp).or_default();
        let had_target = list.iter().any(|fx| fx.id == target_id);
        list.retain(|fx| fx.id != target_id && fx.id != other_id);
        if !had_target {
            list.push(TrackEffectChange {
                id: target_id,
                value: 0,
            });
            self.last_track_fx_id = Some(target_id);
            self.status_notice = Some(if down {
                "Added Stroke Down.".to_string()
            } else {
                "Added Stroke Up.".to_string()
            });
        } else {
            if list.is_empty() {
                self.song.tracks[ti].track_effects.remove(&sp);
            }
            self.status_notice = Some(if down {
                "Removed Stroke Down.".to_string()
            } else {
                "Removed Stroke Up.".to_string()
            });
        }
    }

    /// Pitch-preserving vertical move across adjacent strings (aborts if out-of-range or occupied).
    pub fn move_note_vertical(&mut self, visual_dir: isize) -> bool {
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        if self.cursor.visual_string < 0 || self.cursor.visual_string >= tr.string_count as isize {
            return false;
        }
        let target_v = self.cursor.visual_string + visual_dir;
        if target_v < 0 || target_v >= tr.string_count as isize {
            return false;
        }
        let sp_idx = self.cursor.space_idx;
        if sp_idx >= tr.spaces.len() {
            return false;
        }
        let src_l = Self::visual_to_logical(tr, self.cursor.visual_string);
        let dst_l = Self::visual_to_logical(tr, target_v);
        let src_note = tr.spaces[sp_idx].notes[src_l];
        if src_note == 0 {
            return false;
        }
        if tr.spaces[sp_idx].notes[dst_l] != 0 {
            self.status_notice = Some("Target string already has a note at this space.".to_string());
            return false;
        }

        let new_note = if src_note >= 0x80 {
            let old_fret = (src_note - 0x80) as i16;
            let new_fret = if tr.is_drum {
                old_fret
            } else {
                tr.open_string_midi(src_l) + old_fret - tr.open_string_midi(dst_l)
            };
            if new_fret < 0 || new_fret > tr.highest_note as i16 {
                self.status_notice = Some(format!(
                    "Cannot move note to adjacent string (fret {new_fret} out of 0..={}).",
                    tr.highest_note
                ));
                return false;
            }
            0x80 + new_fret as u8
        } else {
            src_note
        };

        self.push_undo();
        let sp = &mut self.song.tracks[self.cursor.track_idx].spaces[sp_idx];
        let src_eff = sp.effects[src_l];
        sp.notes[src_l] = 0;
        sp.effects[src_l] = 0;
        sp.notes[dst_l] = new_note;
        sp.effects[dst_l] = src_eff;
        self.cursor.visual_string = target_v;
        self.digit_session = None;
        true
    }

    /// Adjusts fretted note numbers (or GM drum numbers) at the cursor or across the selection by `delta`.
    /// Aborts without modifying if any affected note would fall outside `0..=track.highest_note`.
    pub fn adjust_notes_semitones(&mut self, delta: i16) -> bool {
        if delta == 0 {
            return false;
        }
        let mut targets: Vec<(usize, usize, usize)> = Vec::new();
        let mut out_of_range = 0usize;

        if let Some(sel) = self.selection {
            let track_indices: Vec<usize> = if self.select_all_tracks {
                (0..self.song.tracks.len()).collect()
            } else {
                vec![sel.track_idx]
            };
            let anchor_tr = &self.song.tracks[sel.track_idx];
            let plain_start = anchor_tr.track_space_to_plain(sel.start_space);
            let plain_end = anchor_tr.track_space_to_plain(sel.end_space);

            for ti in track_indices {
                let Some(tr) = self.song.tracks.get(ti) else { continue };
                let (s0, s1) = if ti == sel.track_idx {
                    (sel.start_space, sel.end_space)
                } else {
                    (
                        tr.plain_to_track_space(plain_start),
                        tr.plain_to_track_space(plain_end),
                    )
                };
                let str_lim = (tr.string_count as usize).clamp(1, 8);
                for sp_idx in s0..=s1.min(tr.spaces.len().saturating_sub(1)) {
                    for ls in 0..str_lim {
                        let n = tr.spaces[sp_idx].notes[ls];
                        if n >= 0x80 {
                            let new_fret = i16::from(n - 0x80) + delta;
                            if new_fret < 0 || new_fret > i16::from(tr.highest_note) {
                                out_of_range += 1;
                            } else {
                                targets.push((ti, sp_idx, ls));
                            }
                        }
                    }
                }
            }
        } else {
            let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
            if self.cursor.visual_string < 0 || self.cursor.visual_string >= tr.string_count as isize {
                return false;
            }
            let sp_idx = self.cursor.space_idx;
            if sp_idx >= tr.spaces.len() {
                return false;
            }
            let ls = Self::visual_to_logical(tr, self.cursor.visual_string);
            let n = tr.spaces[sp_idx].notes[ls];
            if n < 0x80 {
                return false;
            }
            let new_fret = i16::from(n - 0x80) + delta;
            if new_fret < 0 || new_fret > i16::from(tr.highest_note) {
                self.status_notice = Some(format!(
                    "Cannot adjust note by {delta:+}: fret {new_fret} is out of 0..={}.",
                    tr.highest_note
                ));
                return false;
            }
            targets.push((self.cursor.track_idx, sp_idx, ls));
        }

        if out_of_range > 0 {
            self.status_notice = Some(format!(
                "Cannot adjust selection by {delta:+}: {out_of_range} note(s) would fall outside allowed fret range."
            ));
            return false;
        }
        if targets.is_empty() {
            return false;
        }

        self.push_undo();
        for (ti, sp_idx, ls) in targets {
            let note = &mut self.song.tracks[ti].spaces[sp_idx].notes[ls];
            let new_fret = (i16::from(*note - 0x80) + delta).clamp(0, 127) as u8;
            *note = 0x80 | new_fret;
        }
        self.digit_session = None;
        true
    }

    fn validate_shift_notes(&self, indices: &[usize], anchor_sp: usize, anchor_plain: usize, dir: isize) -> Result<(), String> {
        for &ti in indices {
            let Some(tr) = self.song.tracks.get(ti) else { continue };
            let start = if ti == self.cursor.track_idx {
                anchor_sp
            } else {
                tr.plain_to_track_space(anchor_plain)
            };
            if start >= tr.spaces.len() {
                continue;
            }
            if tr.spaces[start].atr.is_some_and(|a| !a.is_normal()) {
                return Err(
                    "Inserting or deleting spaces inside an Alternate-Time Region is not allowed."
                        .to_string(),
                );
            }
            if dir > 0
                && tr
                    .spaces
                    .last()
                    .is_some_and(|sp| sp.atr.is_some_and(|a| !a.is_normal()))
            {
                return Err(
                    "Cannot insert spaces while an Alternate-Time Region reaches the end of the track."
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    fn apply_shift_notes_unlocked(&mut self, indices: &[usize], anchor_sp: usize, anchor_plain: usize, dir: isize) {
        for &ti in indices {
            let Some(tr) = self.song.tracks.get_mut(ti) else { continue };
            let start = if ti == self.cursor.track_idx {
                anchor_sp
            } else {
                tr.plain_to_track_space(anchor_plain)
            };
            let len = tr.spaces.len();
            if start >= len {
                continue;
            }
            if dir > 0 {
                // Shift right: insert blank normal space at start, pop end
                let plain_start = tr.track_space_to_plain(start);
                tr.spaces.insert(start, TrackSpace::default());
                tr.spaces.pop();
                let mut new_fx = BTreeMap::new();
                for (sp, list) in tr.track_effects.iter() {
                    if *sp < start {
                        new_fx.insert(*sp, list.clone());
                    } else if *sp + 1 < len {
                        new_fx.insert(*sp + 1, list.clone());
                    }
                }
                tr.track_effects = new_fx;
                let mut new_cc7 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc7 {
                    if sp < start {
                        new_cc7.insert(sp, val);
                    } else if sp + 1 < len {
                        new_cc7.insert(sp + 1, val);
                    }
                }
                tr.ext_cc7 = new_cc7;
                let mut new_cc11 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc11 {
                    if sp < start {
                        new_cc11.insert(sp, val);
                    } else if sp + 1 < len {
                        new_cc11.insert(sp + 1, val);
                    }
                }
                tr.ext_cc11 = new_cc11;
                let mut new_delay = BTreeMap::new();
                for (&sp, &val) in &tr.ext_delay {
                    if sp < start {
                        new_delay.insert(sp, val);
                    } else if sp + 1 < len {
                        new_delay.insert(sp + 1, val);
                    }
                }
                tr.ext_delay = new_delay;
                tr.shift_ext_events(plain_start, 1);
            } else if start + 1 < len {
                let plain_start = tr.track_space_to_plain(start);
                tr.spaces.remove(start);
                tr.spaces.push(TrackSpace::default());
                let mut new_fx = BTreeMap::new();
                for (sp, list) in tr.track_effects.iter() {
                    if *sp < start {
                        new_fx.insert(*sp, list.clone());
                    } else if *sp > start {
                        new_fx.insert(*sp - 1, list.clone());
                    }
                }
                tr.track_effects = new_fx;
                let mut new_cc7 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc7 {
                    if sp < start {
                        new_cc7.insert(sp, val);
                    } else if sp > start {
                        new_cc7.insert(sp - 1, val);
                    }
                }
                tr.ext_cc7 = new_cc7;
                let mut new_cc11 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc11 {
                    if sp < start {
                        new_cc11.insert(sp, val);
                    } else if sp > start {
                        new_cc11.insert(sp - 1, val);
                    }
                }
                tr.ext_cc11 = new_cc11;
                let mut new_delay = BTreeMap::new();
                for (&sp, &val) in &tr.ext_delay {
                    if sp < start {
                        new_delay.insert(sp, val);
                    } else if sp > start {
                        new_delay.insert(sp - 1, val);
                    }
                }
                tr.ext_delay = new_delay;
                tr.shift_ext_events(plain_start, -1);
            }
        }
    }

    fn apply_shift_bars_unlocked(&mut self, plain: usize, dir: isize) {
        let max_sp = self.song.plain_space_count;
        let mut next_bars = BTreeMap::new();
        for (&pos, &bl) in &self.song.bar_lines {
            if pos == 0 || pos == max_sp {
                next_bars.insert(pos, bl);
            } else if pos >= plain {
                let moved = (pos as isize + dir).clamp(1, (max_sp.saturating_sub(1)) as isize) as usize;
                next_bars.insert(moved, bl);
            } else {
                next_bars.insert(pos, bl);
            }
        }
        self.song.bar_lines = next_bars;
    }

    pub fn shift_notes(&mut self, all_tracks: bool, dir: isize) -> Result<(), String> {
        if dir == 0 {
            return Ok(());
        }
        let indices: Vec<usize> = if all_tracks {
            (0..self.song.tracks.len()).collect()
        } else {
            vec![self.cursor.track_idx]
        };
        let anchor_sp = self.cursor.space_idx;
        let anchor_plain = self
            .song
            .tracks
            .get(self.cursor.track_idx)
            .map_or(0, |t| t.track_space_to_plain(anchor_sp));

        self.validate_shift_notes(&indices, anchor_sp, anchor_plain, dir)?;
        self.push_undo();
        self.apply_shift_notes_unlocked(&indices, anchor_sp, anchor_plain, dir);
        Ok(())
    }

    /// Duplicates the bar at the cursor across all tracks immediately after the current bar.
    pub fn duplicate_current_bar(&mut self) {
        let (bar_start, bar_end) = self.current_bar_plain_bounds();
        let bar_len = bar_end - bar_start;
        self.push_undo();

        // Shift bar lines at or after bar_end forward by bar_len, preserving bars inside [bar_start, bar_end)
        let mut next_bars = BTreeMap::new();
        for (&pos, &bl) in &self.song.bar_lines {
            if pos <= bar_end {
                next_bars.insert(pos, bl);
            } else {
                next_bars.insert(pos + bar_len, bl);
            }
        }
        // Insert new closing bar line for duplicated bar
        next_bars.entry(bar_end + bar_len).or_insert_with(BarLine::default);
        self.song.bar_lines = next_bars;
        self.song.plain_space_count += bar_len;
        self.song.shift_sections(bar_end, bar_len as isize);

        for tr in &mut self.song.tracks {
            let s0 = tr.plain_to_track_space(bar_start);
            let s1 = tr.plain_to_track_space(bar_end).min(tr.spaces.len());
            if s1 <= s0 {
                continue;
            }
            let slice = tr.spaces[s0..s1].to_vec();
            let slice_len = slice.len();
            tr.spaces.splice(s1..s1, slice);

            let mut updated_fx = BTreeMap::new();
            for (&sp, effs) in &tr.track_effects {
                if sp < s1 {
                    updated_fx.insert(sp, effs.clone());
                    if sp >= s0 {
                        updated_fx.insert(sp + slice_len, effs.clone());
                    }
                } else {
                    updated_fx.insert(sp + slice_len, effs.clone());
                }
            }
            tr.track_effects = updated_fx;

            fn dup_ext<T: Clone>(map: &mut BTreeMap<usize, T>, bar_start: usize, bar_end: usize, bar_len: usize) {
                let old = std::mem::take(map);
                for (p, v) in old {
                    if p < bar_end {
                        map.insert(p, v.clone());
                        if p >= bar_start {
                            map.insert(p + bar_len, v);
                        }
                    } else {
                        map.insert(p + bar_len, v);
                    }
                }
            }
            // Volume and expression are track-space indexed; titles and colors are plain-space.
            dup_ext(&mut tr.ext_cc7, s0, s1, slice_len);
            dup_ext(&mut tr.ext_cc11, s0, s1, slice_len);
            dup_ext(&mut tr.ext_delay, s0, s1, slice_len);
            dup_ext(&mut tr.ext_titles, bar_start, bar_end, bar_len);
            dup_ext(&mut tr.ext_colors, bar_start, bar_end, bar_len);
        }
        self.status_notice = Some(format!("Duplicated {bar_len}-space bar."));
    }

    /// Copies the current bar's contents and overwrites the next bar on the active track.
    pub fn paste_bar_into_next(&mut self) {
        let (bar_start, bar_end) = self.current_bar_plain_bounds();
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return };
        let s0 = tr.plain_to_track_space(bar_start);
        let s1 = tr.plain_to_track_space(bar_end).min(tr.spaces.len());
        if s1 <= s0 {
            return;
        }
        let len = s1 - s0;
        let dst0 = s1;
        if dst0 >= tr.spaces.len() {
            self.status_notice = Some("No following bar to paste into — try Duplicate Bar instead.".to_string());
            return;
        }
        self.push_undo();
        let tr_mut = &mut self.song.tracks[self.cursor.track_idx];
        let src_spaces = tr_mut.spaces[s0..s1].to_vec();
        let mut copied_fx = Vec::new();
        let mut copied_c7 = Vec::new();
        let mut copied_c11 = Vec::new();
        let mut copied_cdly = Vec::new();
        let mut copied_titles = Vec::new();
        let mut copied_colors = Vec::new();
        for offset in 0..len {
            if dst0 + offset >= tr_mut.spaces.len() {
                break;
            }
            tr_mut.spaces[dst0 + offset] = src_spaces[offset].clone();
            if let Some(effs) = tr_mut.track_effects.get(&(s0 + offset)) {
                copied_fx.push((dst0 + offset, effs.clone()));
            } else {
                tr_mut.track_effects.remove(&(dst0 + offset));
            }
            let src_p = tr_mut.track_space_to_plain(s0 + offset);
            let dst_p = tr_mut.track_space_to_plain(dst0 + offset);
            if let Some(&v) = tr_mut.ext_cc7.get(&(s0 + offset)) {
                copied_c7.push((dst0 + offset, v));
            } else {
                tr_mut.ext_cc7.remove(&(dst0 + offset));
            }
            if let Some(&v) = tr_mut.ext_cc11.get(&(s0 + offset)) {
                copied_c11.push((dst0 + offset, v));
            } else {
                tr_mut.ext_cc11.remove(&(dst0 + offset));
            }
            if let Some(&v) = tr_mut.ext_delay.get(&(s0 + offset)) {
                copied_cdly.push((dst0 + offset, v));
            } else {
                tr_mut.ext_delay.remove(&(dst0 + offset));
            }
            if let Some(s) = tr_mut.ext_titles.get(&src_p) {
                copied_titles.push((dst_p, s.clone()));
            } else {
                tr_mut.ext_titles.remove(&dst_p);
            }
            if let Some(s) = tr_mut.ext_colors.get(&src_p) {
                copied_colors.push((dst_p, s.clone()));
            } else {
                tr_mut.ext_colors.remove(&dst_p);
            }
        }
        for (dst, effs) in copied_fx {
            tr_mut.track_effects.insert(dst, effs);
        }
        for (p, v) in copied_c7 {
            tr_mut.ext_cc7.insert(p, v);
        }
        for (p, v) in copied_c11 {
            tr_mut.ext_cc11.insert(p, v);
        }
        for (p, v) in copied_cdly {
            tr_mut.ext_delay.insert(p, v);
        }
        for (p, s) in copied_titles {
            tr_mut.ext_titles.insert(p, s);
        }
        for (p, s) in copied_colors {
            tr_mut.ext_colors.insert(p, s);
        }
        self.cursor.space_idx = dst0;
        self.status_notice = Some("Copied current bar into next bar.".to_string());
    }

    pub fn shift_bar_lines(&mut self, dir: isize) {
        if dir == 0 {
            return;
        }
        let Some(tr) = self.current_track() else { return };
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        self.push_undo();
        self.apply_shift_bars_unlocked(plain, dir);
    }

    pub fn shift_notes_and_bars(&mut self, dir: isize) -> Result<(), String> {
        if dir == 0 {
            return Ok(());
        }
        let indices: Vec<usize> = (0..self.song.tracks.len()).collect();
        let anchor_sp = self.cursor.space_idx;
        let anchor_plain = self
            .song
            .tracks
            .get(self.cursor.track_idx)
            .map_or(0, |t| t.track_space_to_plain(anchor_sp));

        self.validate_shift_notes(&indices, anchor_sp, anchor_plain, dir)?;
        self.push_undo();
        self.apply_shift_notes_unlocked(&indices, anchor_sp, anchor_plain, dir);
        self.apply_shift_bars_unlocked(anchor_plain, dir);
        self.song.shift_sections(anchor_plain, dir);
        Ok(())
    }

    pub fn copy(&mut self, cut: bool) {
        let anchor_ti = self
            .selection
            .map_or(self.cursor.track_idx, |sel| sel.track_idx);
        let Some(anchor_tr) = self.song.tracks.get(anchor_ti) else { return };
        let (s0, s1) = if let Some(sel) = self.selection {
            (
                sel.start_space,
                sel.end_space.min(anchor_tr.spaces.len().saturating_sub(1)),
            )
        } else {
            (self.cursor.space_idx, self.cursor.space_idx)
        };
        let p_start = anchor_tr.track_space_to_plain(s0);
        let p_end = anchor_tr.track_space_to_plain(s1);
        let all_tracks = self.select_all_tracks;

        let track_indices: Vec<usize> = if all_tracks {
            (0..self.song.tracks.len()).collect()
        } else {
            vec![anchor_ti]
        };

        let mut slices = Vec::with_capacity(track_indices.len());
        let mut ranges = Vec::with_capacity(track_indices.len());
        for &ti in &track_indices {
            let tr = &self.song.tracks[ti];
            let ts0 = if ti == anchor_ti {
                s0
            } else {
                tr.plain_to_track_space(p_start)
            };
            let ts1 = if ti == anchor_ti {
                s1
            } else {
                tr.plain_to_track_space(p_end)
            }
            .min(tr.spaces.len().saturating_sub(1));

            let (spaces, fx, ec7, ec11, edly, etitles, ecolors) = if ts0 <= ts1 && ts1 < tr.spaces.len() {
                let sp_vec = tr.spaces[ts0..=ts1].to_vec();
                let mut fx_map = BTreeMap::new();
                let mut c7_map = BTreeMap::new();
                let mut c11_map = BTreeMap::new();
                let mut cdly_map = BTreeMap::new();
                let mut t_map = BTreeMap::new();
                let mut col_map = BTreeMap::new();
                for sp in ts0..=ts1 {
                    if let Some(list) = tr.track_effects.get(&sp) {
                        fx_map.insert(sp - ts0, list.clone());
                    }
                    if let Some(&v) = tr.ext_cc7.get(&sp) {
                        c7_map.insert(sp - ts0, v);
                    }
                    if let Some(&v) = tr.ext_cc11.get(&sp) {
                        c11_map.insert(sp - ts0, v);
                    }
                    if let Some(&v) = tr.ext_delay.get(&sp) {
                        cdly_map.insert(sp - ts0, v);
                    }
                    let plain = tr.track_space_to_plain(sp);
                    if let Some(s) = tr.ext_titles.get(&plain) {
                        t_map.insert(sp - ts0, s.clone());
                    }
                    if let Some(s) = tr.ext_colors.get(&plain) {
                        col_map.insert(sp - ts0, s.clone());
                    }
                }
                (sp_vec, fx_map, c7_map, c11_map, cdly_map, t_map, col_map)
            } else {
                (
                    Vec::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                )
            };
            ranges.push((ti, ts0, ts1));
            slices.push(ClipboardTrackSlice {
                spaces,
                track_effects: fx,
                ext_cc7: ec7,
                ext_cc11: ec11,
                ext_delay: edly,
                ext_titles: etitles,
                ext_colors: ecolors,
                string_count: tr.string_count,
                tuning: tr.tuning,
                transpose_half_steps: tr.transpose_half_steps,
                is_drum: tr.is_drum,
            });
        }

        let count = slices.first().map_or(0, |s| s.spaces.len());
        self.clipboard = Some(ClipboardData { all_tracks, slices });

        if cut {
            self.push_undo();
            for (ti, ts0, ts1) in ranges {
                let tr_mut = &mut self.song.tracks[ti];
                if ts0 <= ts1 && ts1 < tr_mut.spaces.len() {
                    for sp in ts0..=ts1 {
                        tr_mut.spaces[sp].notes = [0; 8];
                        tr_mut.spaces[sp].effects = [0; 8];
                        tr_mut.spaces[sp].top_text = None;
                        tr_mut.spaces[sp].bottom_text = None;
                        tr_mut.track_effects.remove(&sp);
                        tr_mut.ext_cc7.remove(&sp);
                        tr_mut.ext_cc11.remove(&sp);
                        tr_mut.ext_delay.remove(&sp);
                        let plain = tr_mut.track_space_to_plain(sp);
                        tr_mut.ext_titles.remove(&plain);
                        tr_mut.ext_colors.remove(&plain);
                    }
                }
            }
            self.status_notice = Some(if all_tracks {
                format!("Cut {count} space(s) across all tracks.")
            } else {
                format!("Cut {count} space(s).")
            });
        } else {
            self.status_notice = Some(if all_tracks {
                format!("Copied {count} space(s) across all tracks.")
            } else {
                format!("Copied {count} space(s).")
            });
        }
    }

    fn slice_matches_track(slice: &ClipboardTrackSlice, tr: &Track) -> bool {
        if slice.is_drum != tr.is_drum || slice.string_count != tr.string_count {
            return false;
        }
        if slice.transpose_half_steps != tr.transpose_half_steps {
            return false;
        }
        let n = (tr.string_count as usize).min(8);
        (0..n).all(|s| slice.tuning[s] == tr.tuning[s])
    }

    fn slice_has_fretted_notes(slice: &ClipboardTrackSlice) -> bool {
        let n = (slice.string_count as usize).clamp(1, 8);
        slice
            .spaces
            .iter()
            .any(|sp| sp.notes[..n].iter().any(|&v| v >= 0x80))
    }

    pub fn prepare_paste(&self) -> PastePrep {
        let Some(clip) = self.clipboard.as_ref() else {
            return PastePrep::Empty;
        };
        if clip.slices.is_empty() || clip.slices.iter().all(|s| s.spaces.is_empty()) {
            return PastePrep::Empty;
        }
        if clip.all_tracks {
            for (ti, slice) in clip.slices.iter().enumerate() {
                if let Some(tr) = self.song.tracks.get(ti) {
                    if Self::slice_has_fretted_notes(slice) && !Self::slice_matches_track(slice, tr) {
                        return PastePrep::MismatchPrompt;
                    }
                }
            }
            PastePrep::Direct
        } else if let Some(tr) = self.current_track() {
            let slice = &clip.slices[0];
            if Self::slice_has_fretted_notes(slice) && !Self::slice_matches_track(slice, tr) {
                PastePrep::MismatchPrompt
            } else {
                PastePrep::Direct
            }
        } else {
            PastePrep::Empty
        }
    }

    pub fn paste_raw(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            self.status_notice = Some("Clipboard is empty.".to_string());
            return;
        };
        if clip.slices.is_empty() {
            return;
        }
        let Some(cur_tr) = self.current_track() else { return };
        let cursor_plain = cur_tr.track_space_to_plain(self.cursor.space_idx);
        let anchor_ti = self.cursor.track_idx;

        self.push_undo();
        if clip.all_tracks {
            let mut pasted_cols = 0usize;
            for (ti, slice) in clip.slices.iter().enumerate() {
                let Some(tr) = self.song.tracks.get_mut(ti) else { break };
                let tr_len = tr.spaces.len();
                let start = if ti == anchor_ti {
                    self.cursor.space_idx
                } else {
                    tr.plain_to_track_space(cursor_plain)
                };
                pasted_cols = pasted_cols.max(slice.spaces.len());
                for (i, sp_data) in slice.spaces.iter().enumerate() {
                    let dst = start + i;
                    if dst >= tr_len {
                        break;
                    }
                    tr.spaces[dst].notes = sp_data.notes;
                    tr.spaces[dst].effects = sp_data.effects;
                    tr.spaces[dst].top_text = sp_data.top_text;
                    tr.spaces[dst].bottom_text = sp_data.bottom_text;
                    if let Some(effs) = slice.track_effects.get(&i) {
                        tr.track_effects.insert(dst, effs.clone());
                    } else {
                        tr.track_effects.remove(&dst);
                    }
                    if let Some(&v) = slice.ext_cc7.get(&i) {
                        tr.ext_cc7.insert(dst, v);
                    } else {
                        tr.ext_cc7.remove(&dst);
                    }
                    if let Some(&v) = slice.ext_cc11.get(&i) {
                        tr.ext_cc11.insert(dst, v);
                    } else {
                        tr.ext_cc11.remove(&dst);
                    }
                    if let Some(&v) = slice.ext_delay.get(&i) {
                        tr.ext_delay.insert(dst, v);
                    } else {
                        tr.ext_delay.remove(&dst);
                    }
                    let dst_plain = tr.track_space_to_plain(dst);
                    if let Some(s) = slice.ext_titles.get(&i) {
                        tr.ext_titles.insert(dst_plain, s.clone());
                    } else {
                        tr.ext_titles.remove(&dst_plain);
                    }
                    if let Some(s) = slice.ext_colors.get(&i) {
                        tr.ext_colors.insert(dst_plain, s.clone());
                    } else {
                        tr.ext_colors.remove(&dst_plain);
                    }
                }
            }
            self.status_notice = Some(format!("Pasted {pasted_cols} space(s) across all tracks."));
        } else {
            let slice = &clip.slices[0];
            let tr = &mut self.song.tracks[anchor_ti];
            let tr_len = tr.spaces.len();
            let start = self.cursor.space_idx;
            for (i, sp_data) in slice.spaces.iter().enumerate() {
                let dst = start + i;
                if dst >= tr_len {
                    break;
                }
                tr.spaces[dst].notes = sp_data.notes;
                tr.spaces[dst].effects = sp_data.effects;
                tr.spaces[dst].top_text = sp_data.top_text;
                tr.spaces[dst].bottom_text = sp_data.bottom_text;
                if let Some(effs) = slice.track_effects.get(&i) {
                    tr.track_effects.insert(dst, effs.clone());
                } else {
                    tr.track_effects.remove(&dst);
                }
                if let Some(&v) = slice.ext_cc7.get(&i) {
                    tr.ext_cc7.insert(dst, v);
                } else {
                    tr.ext_cc7.remove(&dst);
                }
                if let Some(&v) = slice.ext_cc11.get(&i) {
                    tr.ext_cc11.insert(dst, v);
                } else {
                    tr.ext_cc11.remove(&dst);
                }
                if let Some(&v) = slice.ext_delay.get(&i) {
                    tr.ext_delay.insert(dst, v);
                } else {
                    tr.ext_delay.remove(&dst);
                }
                let dst_plain = tr.track_space_to_plain(dst);
                if let Some(s) = slice.ext_titles.get(&i) {
                    tr.ext_titles.insert(dst_plain, s.clone());
                } else {
                    tr.ext_titles.remove(&dst_plain);
                }
                if let Some(s) = slice.ext_colors.get(&i) {
                    tr.ext_colors.insert(dst_plain, s.clone());
                } else {
                    tr.ext_colors.remove(&dst_plain);
                }
            }
            self.status_notice = Some(format!("Pasted {} space(s).", slice.spaces.len()));
        }
    }

    pub fn paste_mapped(&mut self) -> PasteResultSummary {
        let Some(clip) = self.clipboard.clone() else {
            self.status_notice = Some("Clipboard is empty.".to_string());
            return PasteResultSummary {
                status: ConversionStatus::Success,
                out_of_bounds_count: 0,
                discarded_count: 0,
                details: Vec::new(),
            };
        };
        if clip.slices.is_empty() {
            return PasteResultSummary {
                status: ConversionStatus::Success,
                out_of_bounds_count: 0,
                discarded_count: 0,
                details: Vec::new(),
            };
        }
        let Some(cur_tr) = self.current_track() else {
            return PasteResultSummary {
                status: ConversionStatus::Success,
                out_of_bounds_count: 0,
                discarded_count: 0,
                details: Vec::new(),
            };
        };
        let cursor_plain = cur_tr.track_space_to_plain(self.cursor.space_idx);
        let anchor_ti = self.cursor.track_idx;

        let mut summary = PasteResultSummary {
            status: ConversionStatus::Success,
            out_of_bounds_count: 0,
            discarded_count: 0,
            details: Vec::new(),
        };

        self.push_undo();
        if clip.all_tracks {
            let mut pasted_cols = 0usize;
            for (ti, slice) in clip.slices.iter().enumerate() {
                let Some(tr_snap) = self.song.tracks.get(ti).cloned() else { break };
                let mapped_spaces = if Self::slice_has_fretted_notes(slice)
                    && !Self::slice_matches_track(slice, &tr_snap)
                {
                    let res = retarget_clipboard_spaces(
                        &slice.spaces,
                        slice.string_count,
                        &slice.tuning,
                        slice.transpose_half_steps,
                        slice.is_drum,
                        &tr_snap,
                    );
                    summary.status.escalate(res.status);
                    summary.out_of_bounds_count += res.out_of_bounds_count;
                    summary.discarded_count += res.discarded_count;
                    summary.details.extend(res.details);
                    res.spaces
                } else {
                    slice.spaces.clone()
                };

                let tr = &mut self.song.tracks[ti];
                let tr_len = tr.spaces.len();
                let start = if ti == anchor_ti {
                    self.cursor.space_idx
                } else {
                    tr.plain_to_track_space(cursor_plain)
                };
                pasted_cols = pasted_cols.max(mapped_spaces.len());
                for (i, sp_data) in mapped_spaces.iter().enumerate() {
                    let dst = start + i;
                    if dst >= tr_len {
                        break;
                    }
                    tr.spaces[dst].notes = sp_data.notes;
                    tr.spaces[dst].effects = sp_data.effects;
                    tr.spaces[dst].top_text = sp_data.top_text;
                    tr.spaces[dst].bottom_text = sp_data.bottom_text;
                    if let Some(effs) = slice.track_effects.get(&i) {
                        tr.track_effects.insert(dst, effs.clone());
                    } else {
                        tr.track_effects.remove(&dst);
                    }
                }
            }
            self.status_notice = Some(format!("Mapped & pasted {pasted_cols} space(s) across all tracks."));
        } else {
            let slice = &clip.slices[0];
            let tr_snap = self.song.tracks[anchor_ti].clone();
            let mapped_spaces = if Self::slice_has_fretted_notes(slice)
                && !Self::slice_matches_track(slice, &tr_snap)
            {
                let res = retarget_clipboard_spaces(
                    &slice.spaces,
                    slice.string_count,
                    &slice.tuning,
                    slice.transpose_half_steps,
                    slice.is_drum,
                    &tr_snap,
                );
                summary.status.escalate(res.status);
                summary.out_of_bounds_count += res.out_of_bounds_count;
                summary.discarded_count += res.discarded_count;
                summary.details.extend(res.details);
                res.spaces
            } else {
                slice.spaces.clone()
            };

            let tr = &mut self.song.tracks[anchor_ti];
            let tr_len = tr.spaces.len();
            let start = self.cursor.space_idx;
            for (i, sp_data) in mapped_spaces.iter().enumerate() {
                let dst = start + i;
                if dst >= tr_len {
                    break;
                }
                tr.spaces[dst].notes = sp_data.notes;
                tr.spaces[dst].effects = sp_data.effects;
                tr.spaces[dst].top_text = sp_data.top_text;
                tr.spaces[dst].bottom_text = sp_data.bottom_text;
                if let Some(effs) = slice.track_effects.get(&i) {
                    tr.track_effects.insert(dst, effs.clone());
                } else {
                    tr.track_effects.remove(&dst);
                }
                if let Some(&v) = slice.ext_cc7.get(&i) {
                    tr.ext_cc7.insert(dst, v);
                } else {
                    tr.ext_cc7.remove(&dst);
                }
                if let Some(&v) = slice.ext_cc11.get(&i) {
                    tr.ext_cc11.insert(dst, v);
                } else {
                    tr.ext_cc11.remove(&dst);
                }
                if let Some(&v) = slice.ext_delay.get(&i) {
                    tr.ext_delay.insert(dst, v);
                } else {
                    tr.ext_delay.remove(&dst);
                }
                let dst_plain = tr.track_space_to_plain(dst);
                if let Some(s) = slice.ext_titles.get(&i) {
                    tr.ext_titles.insert(dst_plain, s.clone());
                } else {
                    tr.ext_titles.remove(&dst_plain);
                }
                if let Some(s) = slice.ext_colors.get(&i) {
                    tr.ext_colors.insert(dst_plain, s.clone());
                } else {
                    tr.ext_colors.remove(&dst_plain);
                }
            }
            self.status_notice = Some(format!("Mapped & pasted {} space(s).", slice.spaces.len()));
        }

        summary
    }

    pub fn current_bar_plain_bounds(&self) -> (usize, usize) {
        let cur_plain = self
            .current_track()
            .map_or(0, |t| t.track_space_to_plain(self.cursor.space_idx));
        let bars = self.song.sorted_bar_starts();
        let idx = bars.iter().rposition(|&b| b <= cur_plain).unwrap_or(0);
        let start = bars.get(idx).copied().unwrap_or(0);
        let end = bars
            .get(idx + 1)
            .copied()
            .unwrap_or(self.song.plain_space_count);
        (start, end.max(start + 1))
    }

    pub fn insert_chord(&mut self, root_fret: u8, template_idx: usize, start_visual_str: usize) -> bool {
        let Some(tpl) = CHORD_TEMPLATES.get(template_idx) else { return false };
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        if tr.is_drum {
            self.status_notice = Some("Chord helper is not applicable to drum tracks.".to_string());
            return false;
        }
        let str_count = tr.string_count as usize;
        if start_visual_str >= str_count {
            return false;
        }
        let root_logical = Self::visual_to_logical(tr, start_visual_str as isize);
        let root_midi = tr.open_string_midi(root_logical) + root_fret as i16;
        let max_fret = tr.highest_note as i16;

        // Place chord tones upward visually (from start_visual_str toward string 0 = higher pitch strings)
        self.push_undo();
        let sp = self.cursor.space_idx;
        let mut placed = 0usize;
        for (idx, &interval) in tpl.intervals.iter().enumerate() {
            let target_v = start_visual_str as isize - idx as isize;
            if target_v < 0 {
                break;
            }
            let target_l = Self::visual_to_logical(&self.song.tracks[self.cursor.track_idx], target_v);
            let desired_midi = root_midi + interval;
            let open_midi = self.song.tracks[self.cursor.track_idx].open_string_midi(target_l);
            let mut fret = desired_midi - open_midi;
            while fret < 0 {
                fret += 12;
            }
            while fret > max_fret && fret >= 12 {
                fret -= 12;
            }
            if fret >= 0 && fret <= max_fret {
                self.song.tracks[self.cursor.track_idx].spaces[sp].notes[target_l] = 0x80 + fret as u8;
                placed += 1;
            }
        }
        self.status_notice = Some(format!("Inserted {} chord ({placed} notes).", tpl.name));
        placed > 0
    }

    pub fn insert_scale(&mut self, root_fret: u8, template_idx: usize, step_spaces: usize) -> bool {
        let Some(tpl) = SCALE_TEMPLATES.get(template_idx) else { return false };
        let Some(tr) = self.song.tracks.get(self.cursor.track_idx) else { return false };
        if tr.is_drum {
            self.status_notice = Some("Scale helper is not applicable to drum tracks.".to_string());
            return false;
        }
        let start_v = self.cursor.visual_string.clamp(0, tr.string_count as isize - 1);
        let root_l = Self::visual_to_logical(tr, start_v);
        let root_midi = tr.open_string_midi(root_l) + root_fret as i16;
        let step = step_spaces.clamp(1, 8);
        let max_fret = tr.highest_note as i16;

        self.push_undo();
        let start_sp = self.cursor.space_idx;
        let tr_mut = &mut self.song.tracks[self.cursor.track_idx];
        let mut placed = 0usize;
        for (i, &interval) in tpl.intervals.iter().enumerate() {
            let sp = start_sp + i * step;
            if sp >= tr_mut.spaces.len() {
                break;
            }
            let target_midi = root_midi + interval;
            // Pick best string keeping fret near root_fret (within [root_fret - 2 .. root_fret + 5])
            let mut best: Option<(usize, i16, i16)> = None;
            for ls in 0..(tr_mut.string_count as usize) {
                let fret = target_midi - tr_mut.open_string_midi(ls);
                if fret >= 0 && fret <= max_fret {
                    let dist = (fret - root_fret as i16).abs();
                    if best.is_none_or(|b| dist < b.2) {
                        best = Some((ls, fret, dist));
                    }
                }
            }
            if let Some((ls, fret, _)) = best {
                tr_mut.spaces[sp].notes[ls] = 0x80 + fret as u8;
                placed += 1;
            }
        }
        self.status_notice = Some(format!("Inserted {} scale ({placed} notes).", tpl.name));
        placed > 0
    }

    pub fn toggle_barline_at_cursor(&mut self) {
        let Some(tr) = self.current_track() else { return };
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        if plain == 0 || plain >= self.song.plain_space_count {
            return;
        }
        self.push_undo();
        if self.song.bar_lines.contains_key(&plain) {
            self.song.bar_lines.remove(&plain);
        } else {
            self.song.bar_lines.insert(plain, BarLine::default());
        }
    }

    pub fn toggle_staff_break(&mut self) {
        let Some(tr) = self.current_track() else { return };
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        self.push_undo();
        let entry = self.song.bar_lines.entry(plain).or_default();
        entry.is_double_bar = !entry.is_double_bar;
    }

    pub fn cursor_open_repeat_bar(&self) -> Option<(usize, bool)> {
        let tr = self.current_track()?;
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        let pos = self.song.preceding_bar_line_pos(plain)?;
        let active = self.song.bar_lines.get(&pos)?.is_open_repeat;
        Some((pos, active))
    }

    pub fn cursor_close_repeat_bar(&self) -> Option<(usize, bool, u8)> {
        let tr = self.current_track()?;
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        let pos = self.song.next_bar_line_pos(plain)?;
        let bl = self.song.bar_lines.get(&pos)?;
        Some((pos, bl.is_close_repeat, bl.repeat_count.max(1)))
    }

    pub fn toggle_open_repeat(&mut self) {
        let Some(tr) = self.current_track() else { return };
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        let Some(pos) = self.song.preceding_bar_line_pos(plain) else {
            self.status_notice =
                Some("No bar line before cursor. Add a bar line first.".to_string());
            return;
        };
        self.push_undo();
        if let Some(entry) = self.song.bar_lines.get_mut(&pos) {
            entry.is_open_repeat = !entry.is_open_repeat;
        }
    }

    pub fn set_close_repeat(&mut self, repeat_count: Option<u8>) {
        let Some(tr) = self.current_track() else { return };
        let plain = tr.track_space_to_plain(self.cursor.space_idx);
        let Some(pos) = self.song.next_bar_line_pos(plain) else {
            self.status_notice =
                Some("No bar line after cursor. Add a bar line first.".to_string());
            return;
        };
        self.push_undo();
        if let Some(entry) = self.song.bar_lines.get_mut(&pos) {
            if let Some(count) = repeat_count {
                entry.is_close_repeat = true;
                entry.repeat_count = count.clamp(1, 99);
            } else {
                entry.is_close_repeat = false;
                entry.repeat_count = 1;
            }
        }
    }

    pub fn is_cursor_in_atr(&self) -> bool {
        self.current_track().is_some_and(|tr| {
            tr.spaces
                .get(self.cursor.space_idx)
                .is_some_and(|sp| sp.atr.is_some_and(|a| !a.is_normal()))
        })
    }

    pub fn can_remove_atr(&self) -> bool {
        if let Some(sel) = self.selection {
            let Some(tr) = self.song.tracks.get(sel.track_idx) else {
                return false;
            };
            if tr.spaces.is_empty() {
                return false;
            }
            let s = sel.start_space.min(tr.spaces.len() - 1);
            let e = sel.end_space.min(tr.spaces.len() - 1).max(s);
            (s..=e).any(|k| tr.spaces[k].atr.is_some_and(|a| !a.is_normal()))
        } else {
            self.is_cursor_in_atr()
        }
    }

    pub fn apply_atr(&mut self, den: u8, num: u8) -> Result<(), String> {
        let Some(sel) = self.selection else {
            return Err(
                "You must select at least 1 space before creating an alternate-time region."
                    .to_string(),
            );
        };
        let ti = sel.track_idx;
        let Some(tr) = self.song.tracks.get(ti) else {
            return Err("Invalid track selection.".to_string());
        };
        if tr.spaces.is_empty() {
            return Err("Track has no spaces.".to_string());
        }

        let start_idx = sel.start_space.min(tr.spaces.len() - 1);
        let end_idx = sel.end_space.min(tr.spaces.len() - 1).max(start_idx);
        for k in start_idx..=end_idx {
            if tr.spaces[k].atr.is_some_and(|a| !a.is_normal()) {
                return Err(
                    "Cannot create an alternate-time region over an existing alternate-time region."
                        .to_string(),
                );
            }
        }

        let d = den.max(1) as usize;
        let n = num.max(1) as usize;
        if d == n {
            return Err("1:1 is normal time; choose a different ratio.".to_string());
        }

        let sel_count = end_idx - start_idx + 1;
        if sel_count % d != 0 {
            if d == 2 && n == 3 {
                return Err(
                    "The number of selected spaces must be an even multiple of 2 in order to create a triplet region."
                        .to_string(),
                );
            }
            return Err(format!(
                "The number of selected spaces ({sel_count}) must be an exact multiple of {d} in order to create a {n}:{d} alternate-time region."
            ));
        }

        let target_count = (sel_count / d) * n;
        let ratio = AtrRatio {
            den: den.max(1),
            num: num.max(1),
        };

        self.push_undo();
        let tr_mut = &mut self.song.tracks[ti];
        let splice_end = end_idx + 1;
        let mut new_spaces = Vec::with_capacity(target_count);
        for k in 0..target_count {
            let mut sp = if k < sel_count {
                tr_mut.spaces[start_idx + k].clone()
            } else {
                TrackSpace::default()
            };
            sp.atr = Some(ratio);
            new_spaces.push(sp);
        }

        let delta = target_count as isize - sel_count as isize;
        tr_mut.spaces.splice(start_idx..splice_end, new_spaces);

        if delta != 0 {
            let mut next_fx = BTreeMap::new();
            for (&sp, effs) in &tr_mut.track_effects {
                if sp < start_idx {
                    next_fx.insert(sp, effs.clone());
                } else if sp >= splice_end {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_fx.insert(moved, effs.clone());
                } else if (sp - start_idx) < target_count {
                    next_fx.insert(sp, effs.clone());
                }
            }
            tr_mut.track_effects = next_fx;
            let mut next_cc7 = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_cc7 {
                if sp < start_idx {
                    next_cc7.insert(sp, val);
                } else if sp >= splice_end {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_cc7.insert(moved, val);
                } else if (sp - start_idx) < target_count {
                    next_cc7.insert(sp, val);
                }
            }
            tr_mut.ext_cc7 = next_cc7;
            let mut next_cc11 = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_cc11 {
                if sp < start_idx {
                    next_cc11.insert(sp, val);
                } else if sp >= splice_end {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_cc11.insert(moved, val);
                } else if (sp - start_idx) < target_count {
                    next_cc11.insert(sp, val);
                }
            }
            tr_mut.ext_cc11 = next_cc11;
            let mut next_delay = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_delay {
                if sp < start_idx {
                    next_delay.insert(sp, val);
                } else if sp >= splice_end {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_delay.insert(moved, val);
                } else if (sp - start_idx) < target_count {
                    next_delay.insert(sp, val);
                }
            }
            tr_mut.ext_delay = next_delay;
        }

        self.selection = None;
        self.selection_anchor = None;
        self.cursor.track_idx = ti;
        self.cursor.space_idx = start_idx;
        self.clamp_cursor();
        self.status_notice = Some(format!(
            "Created {n}:{d} ATR ({target_count} spaces across {sel_count} plain spaces)."
        ));
        Ok(())
    }

    pub fn remove_atr(&mut self) -> Result<(), String> {
        let (ti, s, e) = if let Some(sel) = self.selection {
            let ti = sel.track_idx;
            let Some(tr) = self.song.tracks.get(ti) else {
                return Err("Invalid track selection.".to_string());
            };
            if tr.spaces.is_empty() {
                return Err("Track has no spaces.".to_string());
            }
            let s = sel.start_space.min(tr.spaces.len() - 1);
            let e = sel.end_space.min(tr.spaces.len() - 1).max(s);
            if !(s..=e).any(|k| tr.spaces[k].atr.is_some_and(|a| !a.is_normal())) {
                return Err("Selection does not contain an Alternate-Time Region.".to_string());
            }
            (ti, s, e)
        } else {
            let ti = self.cursor.track_idx;
            let Some(tr) = self.song.tracks.get(ti) else {
                return Err("No active track.".to_string());
            };
            let cur = self.cursor.space_idx;
            let target_atr = tr
                .spaces
                .get(cur)
                .and_then(|sp| sp.atr)
                .filter(|a| !a.is_normal());
            let Some(ratio) = target_atr else {
                return Err("Cursor is not inside an Alternate-Time Region.".to_string());
            };
            let mut s = cur;
            while s > 0 && tr.spaces[s - 1].atr == Some(ratio) {
                s -= 1;
            }
            let mut e = cur;
            while e + 1 < tr.spaces.len() && tr.spaces[e + 1].atr == Some(ratio) {
                e += 1;
            }
            (ti, s, e)
        };

        let restored_count = {
            let tr = &self.song.tracks[ti];
            let bounds = exact_plain_boundaries(&tr.spaces);
            let (p0_n, p0_d) = bounds[s];
            let (p1_n, p1_d) = bounds[e + 1];
            if p0_d != 1 || p1_d != 1 || p1_n <= p0_n {
                return Err(
                    "The selected spaces do not map cleanly to an integer number of underlying normal spaces."
                        .to_string(),
                );
            }
            (p1_n - p0_n) as usize
        };

        let old_len = e - s + 1;
        let delta = restored_count as isize - old_len as isize;

        self.push_undo();
        let tr_mut = &mut self.song.tracks[ti];
        let mut restored = Vec::with_capacity(restored_count);
        for k in 0..restored_count {
            let mut sp = if s + k <= e {
                tr_mut.spaces[s + k].clone()
            } else {
                TrackSpace::default()
            };
            sp.atr = None;
            restored.push(sp);
        }
        tr_mut.spaces.splice(s..=e, restored);

        if delta != 0 {
            let mut next_fx = BTreeMap::new();
            for (&sp, effs) in &tr_mut.track_effects {
                if sp < s {
                    next_fx.insert(sp, effs.clone());
                } else if sp > e {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_fx.insert(moved, effs.clone());
                } else if (sp - s) < restored_count {
                    next_fx.insert(sp, effs.clone());
                }
            }
            tr_mut.track_effects = next_fx;
            let mut next_cc7 = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_cc7 {
                if sp < s {
                    next_cc7.insert(sp, val);
                } else if sp > e {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_cc7.insert(moved, val);
                } else if (sp - s) < restored_count {
                    next_cc7.insert(sp, val);
                }
            }
            tr_mut.ext_cc7 = next_cc7;
            let mut next_cc11 = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_cc11 {
                if sp < s {
                    next_cc11.insert(sp, val);
                } else if sp > e {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_cc11.insert(moved, val);
                } else if (sp - s) < restored_count {
                    next_cc11.insert(sp, val);
                }
            }
            tr_mut.ext_cc11 = next_cc11;
            let mut next_delay = BTreeMap::new();
            for (&sp, &val) in &tr_mut.ext_delay {
                if sp < s {
                    next_delay.insert(sp, val);
                } else if sp > e {
                    let moved = (sp as isize + delta).max(0) as usize;
                    next_delay.insert(moved, val);
                } else if (sp - s) < restored_count {
                    next_delay.insert(sp, val);
                }
            }
            tr_mut.ext_delay = next_delay;
        }

        self.selection = None;
        self.selection_anchor = None;
        self.cursor.track_idx = ti;
        self.cursor.space_idx = s;
        self.clamp_cursor();
        self.status_notice = Some(format!("Restored {restored_count} normal space(s)."));
        Ok(())
    }

    pub fn insert_configured_track(&mut self, mut tr: Track) {
        if self.song.tracks.len() >= MAX_RABIT_TRACKS {
            self.status_notice = Some(format!("Maximum of {MAX_RABIT_TRACKS} tracks reached."));
            return;
        }
        self.push_undo();
        let space_count = self.song.plain_space_count.max(16);
        let uid = self.next_uid;
        self.next_uid += 1;
        tr.uid = uid;
        tr.spaces.resize(space_count, TrackSpace::default());
        self.song.tracks.push(tr);
        self.cursor.track_idx = self.song.tracks.len() - 1;
        self.clamp_cursor();
        self.status_notice = Some(format!("Added Track {}.", self.song.tracks.len()));
    }

    pub fn apply_midi_import_to_current_song(
        &mut self,
        smf: &Smf<'_>,
        mappings: &[MidiImportMapping],
        new_tracks: &[Track],
        placement: MidiExistingPlacement,
        settings: &MidiImportSettings,
    ) -> Result<MidiImportSummary, String> {
        let active: Vec<&MidiImportMapping> = mappings
            .iter()
            .filter(|m| !matches!(m.dest, MidiImportDest::Nothing))
            .collect();
        if active.is_empty() {
            return Err("No MIDI tracks are mapped to a destination track.".to_string());
        }

        let new_track_count = active
            .iter()
            .filter(|m| matches!(m.dest, MidiImportDest::NewTrack(_)))
            .count();
        if self.song.tracks.len() + new_track_count > MAX_RABIT_TRACKS {
            return Err(format!(
                "Cannot import {new_track_count} new track(s): Rabit supports at most {MAX_RABIT_TRACKS} tracks."
            ));
        }

        let ppq = smf_ppq(smf)?;
        let insert_plain = match placement {
            MidiExistingPlacement::ReplaceFromStart => 0,
            MidiExistingPlacement::InsertAtCursor => self
                .current_track()
                .map_or(0, |t| t.track_space_to_plain(self.cursor.space_idx)),
        };

        let info_refs: Vec<&SmfTrackInfo> = active.iter().map(|m| &m.info).collect();
        let min_midi_spaces = smf_required_plain_spaces_for_tracks(smf, ppq, &info_refs);
        let (midi_bars, midi_aligned_len) = build_bar_lines_from_smf(smf, ppq, min_midi_spaces);
        let required_end_plain = insert_plain + midi_aligned_len;

        self.push_undo();

        // Extend song length & bar lines if imported MIDI extends past current song end
        if required_end_plain > self.song.plain_space_count {
            let old_end = self.song.plain_space_count;
            let added = required_end_plain - old_end;
            for &bar_plain in midi_bars.keys() {
                let shifted = insert_plain + bar_plain;
                if shifted >= old_end && shifted <= required_end_plain {
                    self.song.bar_lines.entry(shifted).or_default();
                }
            }
            self.song
                .bar_lines
                .entry(required_end_plain)
                .or_default();
            self.song.plain_space_count = required_end_plain;
            for tr in &mut self.song.tracks {
                tr.spaces
                    .resize(tr.spaces.len() + added, TrackSpace::default());
            }
        }

        let song_is_blank = self.song.is_effectively_blank();
        let midi_init_tempo = smf_initial_tempo(smf);
        if matches!(placement, MidiExistingPlacement::ReplaceFromStart)
            && song_is_blank
            && active.iter().any(|m| m.import_fx)
        {
            self.song.initial_tempo = midi_init_tempo;
        }

        let mut summary = MidiImportSummary {
            status: ConversionStatus::Success,
            imported_count: 0,
            out_of_bounds_count: 0,
            discarded_count: 0,
            details: Vec::new(),
        };
        let mut tempo_fx_assigned = false;
        let mut pending_overflow: Vec<(String, u8, Vec<OverflowNoteGroup>)> = Vec::new();

        for m in active {
            let include_tempo = m.import_fx && !tempo_fx_assigned;
            if include_tempo {
                tempo_fx_assigned = true;
            }
            let skip_tempo = match placement {
                MidiExistingPlacement::ReplaceFromStart => Some(self.song.initial_tempo),
                MidiExistingPlacement::InsertAtCursor => Some(
                    self.song
                        .tempo_at_cursor(insert_plain as f64, self.ignore_repeats_on_playback),
                ),
            };

            match m.dest {
                MidiImportDest::Nothing => {}
                MidiImportDest::ExistingTrack(ti) => {
                    if ti >= self.song.tracks.len() {
                        continue;
                    }
                    let (start_sp, end_sp, end_plain, start_aligned, end_aligned) = {
                        let tr = &self.song.tracks[ti];
                        let s_sp = match placement {
                            MidiExistingPlacement::ReplaceFromStart => 0,
                            MidiExistingPlacement::InsertAtCursor => {
                                tr.plain_to_track_space(insert_plain)
                            }
                        };
                        let e_plain =
                            (insert_plain + midi_aligned_len).min(self.song.plain_space_count);
                        let e_sp = if e_plain >= self.song.plain_space_count {
                            tr.spaces.len()
                        } else {
                            tr.plain_to_track_space(e_plain)
                        };
                        let s_ok = (tr.track_space_to_plain_exact(s_sp) - (insert_plain as f64))
                            .abs()
                            < 1e-4;
                        let e_ok =
                            (tr.track_space_to_plain_exact(e_sp) - (e_plain as f64)).abs() < 1e-4;
                        (s_sp, e_sp.max(s_sp), e_plain, s_ok, e_ok)
                    };
                    let mut track_settings = settings.clone();
                    let can_splice_region = start_aligned
                        && end_aligned
                        && insert_plain + midi_aligned_len == end_plain;
                    if !can_splice_region {
                        track_settings.detect_atrs = false;
                    }

                    let target_snap = self.song.tracks[ti].clone();
                    let converted = convert_smf_track_into_spaces(
                        smf,
                        &m.info,
                        ppq,
                        &target_snap,
                        midi_aligned_len,
                        m.import_fx,
                        include_tempo,
                        skip_tempo,
                        &track_settings,
                    );
                    summary.status.escalate(converted.status);
                    summary.out_of_bounds_count += converted.out_of_bounds_count;
                    if converted.overflow_groups.is_empty() {
                        summary.discarded_count += converted.discarded_count;
                    } else {
                        pending_overflow.push((
                            m.info.name.clone(),
                            m.info.program,
                            converted.overflow_groups,
                        ));
                    }
                    summary.details.extend(converted.details);

                    let tr = &mut self.song.tracks[ti];
                    if matches!(placement, MidiExistingPlacement::ReplaceFromStart) {
                        for sp in &mut tr.spaces {
                            sp.notes = [0; 8];
                            sp.effects = [0; 8];
                            sp.top_text = None;
                            sp.bottom_text = None;
                        }
                        if m.import_fx {
                            tr.track_effects.clear();
                        }
                    }

                    if can_splice_region && end_sp <= tr.spaces.len() {
                        let replaced_len = end_sp - start_sp;
                        let new_len = converted.spaces.len();
                        let delta = new_len as isize - replaced_len as isize;
                        tr.spaces.splice(start_sp..end_sp, converted.spaces);
                        if delta != 0 {
                            let mut shifted = BTreeMap::new();
                            for (&sp_idx, effs) in &tr.track_effects {
                                if sp_idx < start_sp {
                                    shifted.insert(sp_idx, effs.clone());
                                } else if sp_idx >= end_sp {
                                    let moved = (sp_idx as isize + delta).max(0) as usize;
                                    shifted.insert(moved, effs.clone());
                                } else if (sp_idx - start_sp) < new_len {
                                    shifted.insert(sp_idx, effs.clone());
                                }
                            }
                            tr.track_effects = shifted;
                        }
                    } else {
                        for (i, sp_data) in converted.spaces.iter().enumerate() {
                            let dst = start_sp + i;
                            if dst >= tr.spaces.len() {
                                break;
                            }
                            tr.spaces[dst].notes = sp_data.notes;
                            tr.spaces[dst].effects = sp_data.effects;
                        }
                    }

                    if m.import_fx || include_tempo {
                        for (rel_sp, effs) in converted.track_effects {
                            let dst_sp = start_sp + rel_sp;
                            if dst_sp < tr.spaces.len() {
                                let dst_list = tr.track_effects.entry(dst_sp).or_default();
                                for fx in effs {
                                    if let Some(ex) = dst_list.iter_mut().find(|e| e.id == fx.id) {
                                        ex.value = fx.value;
                                    } else {
                                        dst_list.push(fx);
                                    }
                                }
                            }
                        }
                    }
                    summary.imported_count += 1;
                }
                MidiImportDest::NewTrack(nt_idx) => {
                    let Some(mut new_tr) = new_tracks.get(nt_idx).cloned() else {
                        continue;
                    };
                    if self.song.tracks.len() >= MAX_RABIT_TRACKS {
                        summary.status.escalate(ConversionStatus::PartialDiscarded);
                        summary.discarded_count += 1;
                        summary.details.push(format!(
                            "{}: skipped because maximum of {MAX_RABIT_TRACKS} tracks was reached.",
                            m.info.name
                        ));
                        continue;
                    }
                    if settings.detect_non_ringing
                        && !new_tr.is_drum
                        && detect_non_ringing_track(smf, &m.info, ppq)
                    {
                        new_tr.dont_let_ring = true;
                    }
                    let converted = convert_smf_track_into_spaces(
                        smf,
                        &m.info,
                        ppq,
                        &new_tr,
                        midi_aligned_len,
                        m.import_fx,
                        include_tempo,
                        skip_tempo,
                        settings,
                    );
                    summary.status.escalate(converted.status);
                    summary.out_of_bounds_count += converted.out_of_bounds_count;
                    if converted.overflow_groups.is_empty() {
                        summary.discarded_count += converted.discarded_count;
                    } else {
                        pending_overflow.push((
                            m.info.name.clone(),
                            m.info.program,
                            converted.overflow_groups,
                        ));
                    }
                    summary.details.extend(converted.details);

                    let total_sp = self.song.plain_space_count.max(16);
                    new_tr.uid = self.next_uid;
                    self.next_uid += 1;
                    new_tr.spaces = vec![TrackSpace::default(); total_sp];
                    new_tr.track_effects.clear();

                    let end_sp = (insert_plain + midi_aligned_len).min(new_tr.spaces.len());
                    if insert_plain <= end_sp {
                        new_tr.spaces.splice(insert_plain..end_sp, converted.spaces);
                    }
                    if m.import_fx || include_tempo {
                        for (rel_sp, effs) in converted.track_effects {
                            let dst = insert_plain + rel_sp;
                            if dst < new_tr.spaces.len() {
                                new_tr.track_effects.insert(dst, effs);
                            }
                        }
                    }
                    self.song.tracks.push(new_tr);
                    summary.imported_count += 1;
                }
            }
        }

        if settings.split_and_consolidate {
            for (base_name, prog, ov_groups) in pending_overflow {
                if self.song.tracks.len() >= MAX_RABIT_TRACKS {
                    let unplaced: usize = ov_groups.iter().map(|g| g.items.len()).sum();
                    if unplaced > 0 {
                        summary.status.escalate(ConversionStatus::PartialDiscarded);
                        summary.discarded_count += unplaced;
                        summary.details.push(format!(
                            "{base_name}: {unplaced} dense polyphonic note(s) exceeded available strings and no spare track slot remained (16 track limit)."
                        ));
                    }
                    continue;
                }

                let uid = self.next_uid;
                self.next_uid += 1;
                let (mut ov_tr, ov_out) = build_overflow_track(
                    smf,
                    ppq,
                    &base_name,
                    prog,
                    ov_groups,
                    midi_aligned_len,
                    uid,
                    settings,
                );
                let ov_spaces = std::mem::take(&mut ov_tr.spaces);
                let total_sp = self.song.plain_space_count.max(16);
                ov_tr.spaces = vec![TrackSpace::default(); total_sp];
                ov_tr.track_effects.clear();
                let end_sp = (insert_plain + midi_aligned_len).min(ov_tr.spaces.len());
                if insert_plain <= end_sp {
                    ov_tr.spaces.splice(insert_plain..end_sp, ov_spaces);
                }
                summary.status.escalate(ov_out.status);
                summary.out_of_bounds_count += ov_out.out_of_bounds_count;
                summary.discarded_count += ov_out.discarded_count;
                summary.details.push(format!(
                    "{base_name}: dense >{}-voice polyphony spilled cleanly onto a second track \"{}\".",
                    if settings.freeform_8strings { 8 } else { 7 },
                    ov_tr.ext_title.as_deref().unwrap_or(&base_name),
                ));
                summary.details.extend(ov_out.details);
                self.song.tracks.push(ov_tr);
                summary.imported_count += 1;
            }
        }

        self.clamp_cursor();
        self.status_notice = Some(format!(
            "Imported {} MIDI track(s) into song.",
            summary.imported_count
        ));
        Ok(summary)
    }

    pub fn delete_track(&mut self, idx: usize) {
        if self.song.tracks.len() <= 1 || idx >= self.song.tracks.len() {
            return;
        }
        self.push_undo();
        self.song.tracks.remove(idx);
        self.selection = None;
        self.selection_anchor = None;
        self.clamp_cursor();
    }

    pub fn apply_merge_tracks(
        &mut self,
        source_indices: &[usize],
        dest_mode: &crate::midi2tab::MergeDestMode,
        custom_dest: Option<&Track>,
        source_action: crate::midi2tab::MergeSourceAction,
        merge_fx: bool,
        settings: &crate::midi2tab::MidiImportSettings,
    ) -> Result<(usize, usize, usize, usize, usize, bool), String> {
        use crate::midi2tab::{merge_song_tracks, MergeDestMode, MergeSourceAction, MAX_RABIT_TRACKS};

        let result = merge_song_tracks(
            &self.song,
            source_indices,
            dest_mode,
            custom_dest,
            merge_fx,
            settings,
        )?;

        let adds_new_track = !matches!(dest_mode, MergeDestMode::Existing(_));
        let will_remove_sources =
            source_action == MergeSourceAction::RemoveIfSuccessful && result.dropped_count == 0;

        let mut remove_indices: Vec<usize> = if will_remove_sources {
            source_indices
                .iter()
                .copied()
                .filter(|&i| {
                    i < self.song.tracks.len()
                        && !matches!(dest_mode, MergeDestMode::Existing(di) if *di == i)
                })
                .collect()
        } else {
            Vec::new()
        };
        remove_indices.sort_unstable();
        remove_indices.dedup();

        // Guard 16-track limit BEFORE modifying song
        let net_tracks = self.song.tracks.len()
            + usize::from(adds_new_track)
            - remove_indices.len();
        if adds_new_track && self.song.tracks.len() >= MAX_RABIT_TRACKS && net_tracks > MAX_RABIT_TRACKS {
            return Err(format!(
                "Cannot create a new destination track because the song already has {MAX_RABIT_TRACKS} tracks (the maximum)."
            ));
        }

        // Guard against removing all tracks
        if self.song.tracks.len() + usize::from(adds_new_track) <= remove_indices.len() {
            if let Some(last) = remove_indices.pop() {
                let _ = last;
            }
        }

        self.push_undo();

        let mut merged = result.merged_track;
        let dest_idx = match *dest_mode {
            MergeDestMode::Existing(di) => {
                merged.uid = self.song.tracks[di].uid;
                self.song.tracks[di] = merged;
                di
            }
            MergeDestMode::Auto | MergeDestMode::NewCustom => {
                merged.uid = self.next_uid;
                self.next_uid += 1;
                let idx = self.song.tracks.len();
                self.song.tracks.push(merged);
                idx
            }
        };

        // Remove source tracks in reverse order and track where destination lands
        let mut final_dest_idx = dest_idx;
        let mut removed_count = 0usize;
        for &ri in remove_indices.iter().rev() {
            if ri < self.song.tracks.len() && self.song.tracks.len() > 1 {
                self.song.tracks.remove(ri);
                removed_count += 1;
                if ri < final_dest_idx {
                    final_dest_idx = final_dest_idx.saturating_sub(1);
                }
            }
        }

        self.selection = None;
        self.selection_anchor = None;
        self.cursor.track_idx = final_dest_idx.min(self.song.tracks.len().saturating_sub(1));
        self.clamp_cursor();

        Ok((
            final_dest_idx,
            result.notes_mapped,
            result.dropped_count,
            result.out_of_bounds_count,
            removed_count,
            result.atr_regions_preserved > 0,
        ))
    }

    pub fn move_track(&mut self, idx: usize, dir: isize) {
        let target = idx as isize + dir;
        if target < 0 || target >= self.song.tracks.len() as isize {
            return;
        }
        self.push_undo();
        self.song.tracks.swap(idx, target as usize);
        self.selection = None;
        self.selection_anchor = None;
        if self.cursor.track_idx == idx {
            self.cursor.track_idx = target as usize;
        } else if self.cursor.track_idx == target as usize {
            self.cursor.track_idx = idx;
        }
    }

    pub fn next_uid(&self) -> u64 {
        self.next_uid
    }

    pub fn apply_skill_song(&mut self, new_song: Song, tracks_created: usize) {
        let first_new_track = if tracks_created > 0 {
            Some(self.song.tracks.len())
        } else {
            None
        };
        self.push_undo();
        self.song = new_song;
        self.next_uid = self
            .next_uid
            .max(self.song.tracks.iter().map(|t| t.uid).max().unwrap_or(0) + 1)
            .saturating_add(tracks_created as u64);
        self.digit_session = None;
        if let Some(ti) = first_new_track {
            self.cursor.track_idx = ti.min(self.song.tracks.len().saturating_sub(1));
            self.selection = None;
            self.selection_anchor = None;
        }
        self.clamp_cursor();
    }

    pub fn add_bars(&mut self, num_bars: usize, spaces_per_bar: usize, at_end: bool) {
        let bars_n = num_bars.clamp(1, 128);
        let spb = spaces_per_bar.clamp(4, 64);
        let added_plain = bars_n * spb;
        self.push_undo();
        if at_end {
            let old_end = self.song.plain_space_count;
            for b in 0..=bars_n {
                self.song.bar_lines.entry(old_end + b * spb).or_default();
            }
            self.song.plain_space_count += added_plain;
            for tr in &mut self.song.tracks {
                tr.spaces.resize(tr.spaces.len() + added_plain, TrackSpace::default());
            }
        } else {
            let (cur_bar_start, _) = self.current_bar_plain_bounds();
            let mut next_bars = BTreeMap::new();
            for (&pos, &bl) in &self.song.bar_lines {
                if pos < cur_bar_start {
                    next_bars.insert(pos, bl);
                } else {
                    next_bars.insert(pos + added_plain, bl);
                }
            }
            for b in 0..bars_n {
                next_bars.entry(cur_bar_start + b * spb).or_default();
            }
            self.song.bar_lines = next_bars;
            self.song.plain_space_count += added_plain;
            self.song.shift_sections(cur_bar_start, added_plain as isize);
            for tr in &mut self.song.tracks {
                let s0 = tr.plain_to_track_space(cur_bar_start);
                tr.spaces.splice(s0..s0, vec![TrackSpace::default(); added_plain]);
                let mut next_fx = BTreeMap::new();
                for (&sp, effs) in &tr.track_effects {
                    if sp < s0 {
                        next_fx.insert(sp, effs.clone());
                    } else {
                        next_fx.insert(sp + added_plain, effs.clone());
                    }
                }
                tr.track_effects = next_fx;
                let mut next_cc7 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc7 {
                    if sp < s0 {
                        next_cc7.insert(sp, val);
                    } else {
                        next_cc7.insert(sp + added_plain, val);
                    }
                }
                tr.ext_cc7 = next_cc7;
                let mut next_cc11 = BTreeMap::new();
                for (&sp, &val) in &tr.ext_cc11 {
                    if sp < s0 {
                        next_cc11.insert(sp, val);
                    } else {
                        next_cc11.insert(sp + added_plain, val);
                    }
                }
                tr.ext_cc11 = next_cc11;
                let mut next_delay = BTreeMap::new();
                for (&sp, &val) in &tr.ext_delay {
                    if sp < s0 {
                        next_delay.insert(sp, val);
                    } else {
                        next_delay.insert(sp + added_plain, val);
                    }
                }
                tr.ext_delay = next_delay;
                tr.shift_ext_events(cur_bar_start, added_plain as isize);
            }
        }
    }

    pub fn recreate_bar_lines(&mut self, spaces_per_bar: usize) {
        let spb = spaces_per_bar.clamp(4, 64);
        self.push_undo();
        self.song.bar_lines.clear();
        let mut p = 0usize;
        while p <= self.song.plain_space_count {
            self.song.bar_lines.insert(p, BarLine::default());
            p += spb;
        }
        self.song
            .bar_lines
            .entry(self.song.plain_space_count)
            .or_default();
    }

    fn trailing_unused_crop_after_cursor(&self) -> (usize, usize, usize) {
        let total_plain = self.song.plain_space_count;
        if total_plain == 0 {
            return (0, total_plain, 0);
        }
        let (_, cur_bar_end) = self.current_bar_plain_bounds();
        let mut starts = self.song.sorted_bar_starts();
        if starts.first().copied() != Some(0) {
            starts.insert(0, 0);
        }

        let track_bounds: Vec<Vec<(i128, i128)>> = self
            .song
            .tracks
            .iter()
            .map(|tr| exact_plain_boundaries(&tr.spaces))
            .collect();

        let mut bars_to_remove = 0usize;
        let mut crop_start = total_plain;

        for i in (0..starts.len()).rev() {
            let b_start = starts[i];
            let b_end = starts.get(i + 1).copied().unwrap_or(total_plain);
            if b_end <= b_start || b_start < cur_bar_end {
                break;
            }
            if self
                .song
                .sections
                .iter()
                .any(|sec| sec.space >= b_start && sec.space < b_end)
            {
                break;
            }
            if self
                .song
                .bar_lines
                .get(&b_start)
                .is_some_and(|bl| bl.is_open_repeat || bl.is_double_bar)
            {
                break;
            }
            if self
                .song
                .bar_lines
                .get(&b_end)
                .is_some_and(|bl| bl.is_close_repeat)
            {
                break;
            }

            let mut used = false;
            for (ti, tr) in self.song.tracks.iter().enumerate() {
                if tr.ext_titles.range(b_start..b_end).next().is_some()
                    || tr.ext_colors.range(b_start..b_end).next().is_some()
                {
                    used = true;
                    break;
                }
                let bounds = &track_bounds[ti];
                let s0 = bounds.iter().position(|&(n, d)| d == 1 && n == b_start as i128);
                let s1 = bounds.iter().position(|&(n, d)| d == 1 && n == b_end as i128);
                let (Some(s0), Some(s1)) = (s0, s1) else {
                    used = true;
                    break;
                };
                if s1 <= s0 || s1 > tr.spaces.len() {
                    used = true;
                    break;
                }
                if tr.track_effects.range(s0..s1).next().is_some()
                    || tr.ext_cc7.range(s0..s1).next().is_some()
                    || tr.ext_cc11.range(s0..s1).next().is_some()
                    || tr.ext_delay.range(s0..s1).next().is_some()
                {
                    used = true;
                    break;
                }
                for sp in &tr.spaces[s0..s1] {
                    if sp.atr.is_some_and(|a| !a.is_normal())
                        || sp.notes.iter().any(|&n| n != 0)
                        || sp.effects.iter().any(|&e| e != 0)
                        || sp.top_text.is_some()
                        || sp.bottom_text.is_some()
                    {
                        used = true;
                        break;
                    }
                }
                if used {
                    break;
                }
            }

            if used {
                break;
            }
            crop_start = b_start;
            bars_to_remove += 1;
        }

        (
            bars_to_remove,
            crop_start,
            total_plain.saturating_sub(crop_start),
        )
    }

    pub fn count_unused_bars_after_cursor(&self) -> (usize, usize) {
        let (bars, _, spaces) = self.trailing_unused_crop_after_cursor();
        (bars, spaces)
    }

    pub fn remove_unused_bars_after_cursor(&mut self) -> (usize, usize) {
        let (bars_removed, crop_start, spaces_removed) =
            self.trailing_unused_crop_after_cursor();
        if bars_removed == 0 {
            self.status_notice = Some("No unused trailing bars after cursor position.".to_string());
            return (0, 0);
        }

        self.push_undo();
        self.song.sections.retain(|sec| sec.space < crop_start);
        self.song.bar_lines.retain(|&pos, _| pos <= crop_start);
        self.song.bar_lines.entry(crop_start).or_default();
        self.song.plain_space_count = crop_start;

        for tr in &mut self.song.tracks {
            let cut_sp = tr.plain_to_track_space(crop_start).min(tr.spaces.len());
            tr.spaces.truncate(cut_sp);
            tr.track_effects.retain(|&sp, _| sp < cut_sp);
            tr.ext_cc7.retain(|&sp, _| sp < cut_sp);
            tr.ext_cc11.retain(|&sp, _| sp < cut_sp);
            tr.ext_delay.retain(|&sp, _| sp < cut_sp);
            tr.ext_titles.retain(|&p, _| p < crop_start);
            tr.ext_colors.retain(|&p, _| p < crop_start);
        }

        self.selection = None;
        self.selection_anchor = None;
        self.digit_session = None;
        self.clamp_cursor();
        self.status_notice = Some(format!(
            "Removed {bars_removed} unused bar(s) ({spaces_removed} space(s))."
        ));
        (bars_removed, spaces_removed)
    }

    pub fn add_or_update_track_effect(&mut self, fx: TrackEffectChange) {
        let sp = self.cursor.space_idx;
        let ti = self.cursor.track_idx;
        if ti >= self.song.tracks.len() {
            return;
        }
        self.push_undo();
        self.last_track_fx_id = Some(fx.id);
        let list = self.song.tracks[ti].track_effects.entry(sp).or_default();
        if let Some(existing) = list.iter_mut().find(|e| e.id == fx.id) {
            existing.value = fx.value;
        } else {
            list.push(fx);
        }
    }

    pub fn set_track_effects_at(&mut self, ti: usize, sp: usize, effects: Vec<TrackEffectChange>) {
        if ti >= self.song.tracks.len() || sp >= self.song.tracks[ti].spaces.len() {
            return;
        }
        self.push_undo();
        if let Some(first) = effects.first() {
            self.last_track_fx_id = Some(first.id);
        }
        let map = &mut self.song.tracks[ti].track_effects;
        if effects.is_empty() {
            map.remove(&sp);
        } else {
            map.insert(sp, effects);
        }
    }

    pub fn selection_contains_atr(&self) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        let tracks: Vec<usize> = if self.select_all_tracks {
            (0..self.song.tracks.len()).collect()
        } else {
            vec![sel.track_idx]
        };
        let Some(anchor_tr) = self.song.tracks.get(sel.track_idx) else {
            return false;
        };
        let p_start = anchor_tr.track_space_to_plain(sel.start_space);
        let p_end = anchor_tr.track_space_to_plain(sel.end_space);
        for ti in tracks {
            let Some(tr) = self.song.tracks.get(ti) else { continue };
            let s0 = if ti == sel.track_idx {
                sel.start_space
            } else {
                tr.plain_to_track_space(p_start)
            };
            let s1 = if ti == sel.track_idx {
                sel.end_space
            } else {
                tr.plain_to_track_space(p_end)
            }
            .min(tr.spaces.len().saturating_sub(1));
            if s0 <= s1
                && (s0..=s1).any(|k| tr.spaces[k].atr.is_some_and(|a| !a.is_normal()))
            {
                return true;
            }
        }
        false
    }

    pub fn clear_specific_track_effects_in_selection(
        &mut self,
        effect_ids: &[u16],
        label: &str,
    ) {
        let Some(sel) = self.selection else { return };
        let Some(anchor_tr) = self.song.tracks.get(sel.track_idx) else { return };
        let tracks_to_clear: Vec<usize> = if self.select_all_tracks {
            (0..self.song.tracks.len()).collect()
        } else {
            vec![sel.track_idx]
        };
        let p_start = anchor_tr.track_space_to_plain(sel.start_space);
        let p_end = anchor_tr.track_space_to_plain(sel.end_space);

        let mut any_match = false;
        for &ti in &tracks_to_clear {
            let Some(tr) = self.song.tracks.get(ti) else { continue };
            let s0 = if ti == sel.track_idx {
                sel.start_space
            } else {
                tr.plain_to_track_space(p_start)
            };
            let s1 = if ti == sel.track_idx {
                sel.end_space
            } else {
                tr.plain_to_track_space(p_end)
            }
            .min(tr.spaces.len().saturating_sub(1));
            for sp in s0..=s1 {
                if let Some(list) = tr.track_effects.get(&sp) {
                    if list.iter().any(|fx| effect_ids.contains(&fx.id)) {
                        any_match = true;
                        break;
                    }
                }
                let plain = tr.track_space_to_plain(sp);
                if (effect_ids.contains(&track_fx::EXT_CC7) && tr.ext_cc7.contains_key(&sp))
                    || (effect_ids.contains(&track_fx::EXT_CC11) && tr.ext_cc11.contains_key(&sp))
                    || (effect_ids.contains(&track_fx::EXT_DELAY) && tr.ext_delay.contains_key(&sp))
                    || (effect_ids.contains(&track_fx::EXT_TITLE) && tr.ext_titles.contains_key(&plain))
                    || (effect_ids.contains(&track_fx::EXT_COLOR) && tr.ext_colors.contains_key(&plain))
                {
                    any_match = true;
                    break;
                }
            }
            if any_match {
                break;
            }
        }

        if !any_match {
            self.status_notice = Some(format!("No {label} effects in selection."));
            return;
        }

        self.push_undo();
        for ti in tracks_to_clear {
            let Some(tr) = self.song.tracks.get_mut(ti) else { continue };
            let s0 = if ti == sel.track_idx {
                sel.start_space
            } else {
                tr.plain_to_track_space(p_start)
            };
            let s1 = if ti == sel.track_idx {
                sel.end_space
            } else {
                tr.plain_to_track_space(p_end)
            }
            .min(tr.spaces.len().saturating_sub(1));
            for sp in s0..=s1 {
                let remove_key = if let Some(list) = tr.track_effects.get_mut(&sp) {
                    list.retain(|fx| !effect_ids.contains(&fx.id));
                    list.is_empty()
                } else {
                    false
                };
                if remove_key {
                    tr.track_effects.remove(&sp);
                }
                let plain = tr.track_space_to_plain(sp);
                if effect_ids.contains(&track_fx::EXT_CC7) {
                    tr.ext_cc7.remove(&sp);
                }
                if effect_ids.contains(&track_fx::EXT_CC11) {
                    tr.ext_cc11.remove(&sp);
                }
                if effect_ids.contains(&track_fx::EXT_DELAY) {
                    tr.ext_delay.remove(&sp);
                }
                if effect_ids.contains(&track_fx::EXT_TITLE) {
                    tr.ext_titles.remove(&plain);
                }
                if effect_ids.contains(&track_fx::EXT_COLOR) {
                    tr.ext_colors.remove(&plain);
                }
            }
        }
        self.status_notice = Some(format!("Cleared {label} effects in selection."));
    }

    pub fn apply_fade_slide(
        &mut self,
        effect_ids: &[u16],
        from_val: i32,
        to_val: i32,
        resolution_mult: Option<u8>,
        shape: FadeShape,
    ) -> Result<(), String> {
        if effect_ids.is_empty() {
            return Err("Select at least one track effect to fade or slide.".to_string());
        }
        let Some(sel) = self.selection else {
            return Err("Select at least 3 spaces before applying Fade/Slide.".to_string());
        };
        let Some(anchor_tr) = self.song.tracks.get(sel.track_idx) else {
            return Err("Invalid track selection.".to_string());
        };
        let sel_len = sel.end_space.saturating_sub(sel.start_space) + 1;
        if sel_len < 3 {
            return Err("Select at least 3 spaces before applying Fade/Slide.".to_string());
        }
        if resolution_mult.is_some() && self.selection_contains_atr() {
            return Err(
                "Cannot increase resolution inside a selection that already contains an Alternate-Time Region."
                    .to_string(),
            );
        }

        let is_pitch_bend = effect_ids.contains(&track_fx::PITCH_BEND);
        let tracks_to_apply: Vec<usize> = if self.select_all_tracks {
            (0..self.song.tracks.len()).collect()
        } else {
            vec![sel.track_idx]
        };
        let p_start = anchor_tr.track_space_to_plain(sel.start_space);
        let p_end = anchor_tr.track_space_to_plain(sel.end_space);

        self.push_undo();
        let mut new_anchor_end = sel.end_space;
        let mut total_placed = 0usize;

        for ti in tracks_to_apply {
            let Some(tr) = self.song.tracks.get_mut(ti) else { continue };
            let s0 = if ti == sel.track_idx {
                sel.start_space
            } else {
                tr.plain_to_track_space(p_start)
            };
            let s1 = if ti == sel.track_idx {
                sel.end_space
            } else {
                tr.plain_to_track_space(p_end)
            }
            .min(tr.spaces.len().saturating_sub(1));
            if s1 < s0 || s1.saturating_sub(s0) + 1 < 2 {
                continue;
            }

            let n_steps = if let Some(mult) = resolution_mult {
                let m = (mult as usize).clamp(2, 10);
                let orig_len = s1 - s0 + 1;
                let new_len = orig_len * m;
                let ratio = AtrRatio {
                    den: 1,
                    num: m as u8,
                };
                let orig_slice = tr.spaces[s0..=s1].to_vec();
                let mut expanded = vec![
                    TrackSpace {
                        atr: Some(ratio),
                        ..TrackSpace::default()
                    };
                    new_len
                ];
                for (k, mut orig_sp) in orig_slice.into_iter().enumerate() {
                    orig_sp.atr = Some(ratio);
                    expanded[k * m] = orig_sp;
                }
                tr.spaces.splice(s0..=s1, expanded);

                let delta = new_len as isize - orig_len as isize;
                let mut next_fx = BTreeMap::new();
                for (&sp, effs) in &tr.track_effects {
                    if sp < s0 {
                        next_fx.insert(sp, effs.clone());
                    } else if sp <= s1 {
                        let mut filtered = effs.clone();
                        filtered.retain(|fx| !effect_ids.contains(&fx.id));
                        if !filtered.is_empty() {
                            next_fx.insert(s0 + (sp - s0) * m, filtered);
                        }
                    } else {
                        let moved = (sp as isize + delta).max(0) as usize;
                        next_fx.insert(moved, effs.clone());
                    }
                }
                tr.track_effects = next_fx;
                let mut next_cc7 = BTreeMap::new();
                let overwrite_cc7 = effect_ids.contains(&track_fx::EXT_CC7);
                for (&sp, &val) in &tr.ext_cc7 {
                    if sp < s0 {
                        next_cc7.insert(sp, val);
                    } else if sp <= s1 {
                        if !overwrite_cc7 {
                            next_cc7.insert(s0 + (sp - s0) * m, val);
                        }
                    } else {
                        let moved = (sp as isize + delta).max(0) as usize;
                        next_cc7.insert(moved, val);
                    }
                }
                tr.ext_cc7 = next_cc7;
                let mut next_cc11 = BTreeMap::new();
                let overwrite_cc11 = effect_ids.contains(&track_fx::EXT_CC11);
                for (&sp, &val) in &tr.ext_cc11 {
                    if sp < s0 {
                        next_cc11.insert(sp, val);
                    } else if sp <= s1 {
                        if !overwrite_cc11 {
                            next_cc11.insert(s0 + (sp - s0) * m, val);
                        }
                    } else {
                        let moved = (sp as isize + delta).max(0) as usize;
                        next_cc11.insert(moved, val);
                    }
                }
                tr.ext_cc11 = next_cc11;
                let mut next_delay = BTreeMap::new();
                let overwrite_delay = effect_ids.contains(&track_fx::EXT_DELAY);
                for (&sp, &val) in &tr.ext_delay {
                    if sp < s0 {
                        next_delay.insert(sp, val);
                    } else if sp <= s1 {
                        if !overwrite_delay {
                            next_delay.insert(s0 + (sp - s0) * m, val);
                        }
                    } else {
                        let moved = (sp as isize + delta).max(0) as usize;
                        next_delay.insert(moved, val);
                    }
                }
                tr.ext_delay = next_delay;
                new_len
            } else {
                for sp in s0..=s1 {
                    let remove_key = if let Some(list) = tr.track_effects.get_mut(&sp) {
                        list.retain(|fx| !effect_ids.contains(&fx.id));
                        list.is_empty()
                    } else {
                        false
                    };
                    if remove_key {
                        tr.track_effects.remove(&sp);
                    }
                    if effect_ids.contains(&track_fx::EXT_CC7) {
                        tr.ext_cc7.remove(&sp);
                    }
                    if effect_ids.contains(&track_fx::EXT_CC11) {
                        tr.ext_cc11.remove(&sp);
                    }
                    if effect_ids.contains(&track_fx::EXT_DELAY) {
                        tr.ext_delay.remove(&sp);
                    }
                }
                s1 - s0 + 1
            };

            if ti == sel.track_idx {
                new_anchor_end = s0 + n_steps - 1;
            }

            let denom = (n_steps.saturating_sub(1)).max(1) as f64;
            let mut last_emitted: Option<i32> = None;

            for i in 0..n_steps {
                let t = (i as f64) / denom;
                let progress = match shape {
                    FadeShape::Linear => t,
                    FadeShape::Decel => (1.0 + 15.0 * t).ln() / 16.0_f64.ln(),
                    FadeShape::Accel => 1.0 - (1.0 + 15.0 * (1.0 - t)).ln() / 16.0_f64.ln(),
                };
                let raw = (from_val as f64 + (to_val - from_val) as f64 * progress).round() as i32;
                let clamped = if is_pitch_bend {
                    raw.clamp(-2400, 2400)
                } else {
                    raw.clamp(0, 127)
                };

                if i == 0 || last_emitted != Some(clamped) {
                    last_emitted = Some(clamped);
                    let encoded = if is_pitch_bend {
                        (clamped as i16) as u16
                    } else {
                        clamped as u16
                    };
                    let target_sp = s0 + i;
                    let mut wrote_any = false;
                    for &id in effect_ids {
                        if id == track_fx::EXT_CC7 {
                            tr.ext_cc7.insert(target_sp, clamped.clamp(0, 127) as u8);
                            wrote_any = true;
                        } else if id == track_fx::EXT_CC11 {
                            tr.ext_cc11.insert(target_sp, clamped.clamp(0, 127) as u8);
                            wrote_any = true;
                        } else {
                            tr.track_effects
                                .entry(target_sp)
                                .or_default()
                                .push(TrackEffectChange { id, value: encoded });
                            wrote_any = true;
                        }
                    }
                    if wrote_any {
                        total_placed += 1;
                    }
                }
            }
        }

        self.last_track_fx_id = effect_ids.first().copied();
        self.selection = Some(SelectionRange {
            track_idx: sel.track_idx,
            start_space: sel.start_space,
            end_space: new_anchor_end,
        });
        self.clamp_cursor();
        self.status_notice = Some(format!(
            "Applied Fade/Slide ({total_placed} keyframe step(s))."
        ));
        Ok(())
    }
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

fn exact_plain_boundaries(spaces: &[TrackSpace]) -> Vec<(i128, i128)> {
    let mut out = Vec::with_capacity(spaces.len() + 1);
    let (mut cur_n, mut cur_d) = (0i128, 1i128);
    out.push((cur_n, cur_d));
    for sp in spaces {
        let (f_n, f_d) = match sp.atr {
            Some(a) if !a.is_normal() => (a.den.max(1) as i128, a.num.max(1) as i128),
            _ => (1i128, 1i128),
        };
        let next_n = cur_n * f_d + f_n * cur_d;
        let next_d = cur_d * f_d;
        let g = gcd_i128(next_n, next_d);
        cur_n = next_n / g;
        cur_d = next_d / g;
        out.push((cur_n, cur_d));
    }
    out
}

#[allow(dead_code)]
pub fn create_showcase_song() -> Song {
    let mut song = Song::blank(16, 4);
    song.initial_tempo = 128;
    song.metadata.title = "Midnight Skyline".to_string();
    song.metadata.artist = "Rabit Showcase".to_string();
    song.metadata.album = "Modern Tablature".to_string();
    song.metadata.transcribed_by = "Rabit Studio".to_string();
    song.metadata.comment =
        "Demonstrates soft notes (85% vel), inline phrasing (5h6p5), track effects (V/T/R/+), and repeats."
            .to_string();

    if let Some(bl) = song.bar_lines.get_mut(&0) {
        bl.is_open_repeat = true;
    }
    if let Some(bl) = song.bar_lines.get_mut(&32) {
        bl.is_double_bar = true;
        bl.is_close_repeat = true;
        bl.repeat_count = 1;
    }

    // Track 1: Clean Electric Guitar
    {
        let tr = &mut song.tracks[0];
        tr.clean_program = 27;
        tr.volume = 104;
        tr.reverb = 40;
        tr.pan = 48;
        tr.show_top_line_text = true;
        tr.show_bottom_line_text = true;

        let riff: &[(usize, usize, u8, u8)] = &[
            // Bar 1
            (0, 0, 0, 0),
            (2, 1, 2, 0),
            (4, 2, 2, 0),
            (6, 3, 0, 0x28),
            (8, 2, 5, 0),
            (9, 2, 6, 0x68), // h
            (10, 2, 5, 0x70), // p
            (12, 1, 2, 0),
            (14, 0, 0, 0x28),
            // Bar 2
            (16, 1, 3, 0),
            (18, 2, 5, 0),
            (20, 3, 5, 0),
            (22, 4, 5, 0x28),
            (24, 4, 7, 0x2F), // /
            (26, 4, 8, 0x7E), // ~
            (28, 3, 5, 0),
            // Bar 3
            (32, 0, 3, 0),
            (34, 1, 5, 0),
            (36, 2, 5, 0),
            (38, 3, 4, 0),
            (40, 4, 5, 0),
            (42, 3, 4, 0x28),
            (44, 2, 5, 0),
            // Bar 4
            (48, 0, 5, 0),
            (50, 1, 7, 0),
            (52, 2, 7, 0),
            (54, 3, 5, 0),
            (56, 3, 7, 0x62), // bend
            (60, 0, 0, 0),
        ];
        for &(sp, ls, fret, eff) in riff {
            tr.spaces[sp].notes[ls] = 0x80 + fret;
            tr.spaces[sp].effects[ls] = eff;
        }
        for (i, ch) in "Intro Riff".bytes().enumerate() {
            tr.spaces[i].top_text = Some(ch);
        }
        for (i, ch) in "let ring".bytes().enumerate() {
            tr.spaces[32 + i].bottom_text = Some(ch);
        }
        tr.track_effects.insert(
            0,
            vec![
                TrackEffectChange { id: track_fx::VOLUME, value: 108 },
                TrackEffectChange { id: track_fx::REVERB, value: 48 },
            ],
        );
        tr.track_effects.insert(
            32,
            vec![TrackEffectChange { id: track_fx::TEMPO, value: 136 }],
        );
        tr.track_effects.insert(
            48,
            vec![TrackEffectChange { id: track_fx::VOLUME, value: 118 }],
        );
    }

    // Track 2: Fingered Bass
    let mut bass = Track::new(InstrumentKind::Bass4, 64, 2);
    bass.clean_program = 33;
    bass.volume = 110;
    bass.pan = 64;
    for bar in 0..4 {
        let base = bar * 16;
        let root = [0u8, 3, 3, 5][bar];
        bass.spaces[base].notes[0] = 0x80 + root;
        bass.spaces[base + 4].notes[0] = 0x80 + root;
        bass.spaces[base + 6].notes[0] = 0x80 + root;
        bass.spaces[base + 6].effects[0] = 0x28;
        bass.spaces[base + 8].notes[1] = 0x80 + root + 2;
        bass.spaces[base + 12].notes[0] = 0x80 + root;
    }
    song.tracks.push(bass);

    // Track 3: Drums
    let mut drums = Track::new(InstrumentKind::Drums6, 64, 3);
    for bar in 0..4 {
        let base = bar * 16;
        for q in 0..4 {
            let sp = base + q * 4;
            drums.spaces[sp].notes[2] = 0x80 + 42; // Closed Hi-Hat
            drums.spaces[sp + 2].notes[2] = 0x80 + 42;
            drums.spaces[sp + 2].effects[2] = 0x28;
            if q == 0 || q == 2 {
                drums.spaces[sp].notes[0] = 0x80 + 36; // Kick
            } else {
                drums.spaces[sp].notes[1] = 0x80 + 38; // Snare
            }
        }
    }
    song.tracks.push(drums);

    song
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AtrRatio, TrackSpace};

    /// Volume and expression events follow track spaces, which differ from plain
    /// spaces after an alternate-time region.
    fn editor_with_triplet_bar() -> EditorState {
        let mut ed = EditorState::new();
        ed.load_song(Song::blank(4, 3), None);
        // Bar 1 holds a 3:2 triplet region: 4 plain spaces become 6 track spaces.
        let triplet = TrackSpace { atr: Some(AtrRatio { den: 2, num: 3 }), ..TrackSpace::default() };
        ed.song.tracks[0].spaces.splice(0..4, vec![triplet; 6]);
        ed.cursor.track_idx = 0;
        ed.cursor.space_idx = 6; // first space of bar 2
        ed.song.tracks[0].ext_cc7.insert(5, 50); // last triplet space of bar 1
        ed.song.tracks[0].ext_cc7.insert(7, 70); // bar 2
        ed.song.tracks[0].ext_cc11.insert(10, 100); // bar 3
        ed.song.tracks[0].ext_delay.insert(7, Default::default()); // bar 2
        ed
    }

    #[test]
    fn duplicate_bar_keeps_volume_events_in_place() {
        let mut ed = editor_with_triplet_bar();
        ed.duplicate_current_bar();
        let tr = &ed.song.tracks[0];
        assert_eq!(tr.ext_cc7, BTreeMap::from([(5, 50), (7, 70), (11, 70)]));
        assert_eq!(tr.ext_cc11, BTreeMap::from([(14, 100)]));
        assert_eq!(tr.ext_delay.keys().copied().collect::<Vec<_>>(), [7, 11]);
    }

    #[test]
    fn paste_bar_into_next_copies_volume_events() {
        let mut ed = editor_with_triplet_bar();
        ed.paste_bar_into_next();
        let tr = &ed.song.tracks[0];
        assert_eq!(tr.ext_cc7, BTreeMap::from([(5, 50), (7, 70), (11, 70)]));
        assert!(tr.ext_cc11.is_empty());
    }
}
