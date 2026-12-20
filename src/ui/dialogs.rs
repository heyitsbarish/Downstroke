use crate::editor::{
    EditorState, FadeShape, MidiExistingPlacement, MidiImportDest, MidiImportMapping,
};
use crate::ipc::read_clipboard_text_os;
#[cfg(not(target_os = "macos"))]
use crate::midi::{probe_rsynth_pipe, MidiEngine, RSYNTH_PIPE_PORT_NAME};
#[cfg(target_os = "macos")]
use crate::midi::{MidiEngine, BUILTIN_SYNTH_PORT_NAME};
#[cfg(target_os = "macos")]
use super::widgets::{checkbox, radio_value};
use crate::midi2tab::{
    configure_auto_new_track, retarget_clipboard_spaces, MidiImportSettings, SmfTrackInfo,
    MAX_RABIT_TRACKS,
};
use crate::model::{
    gm_drum_kit_emoji, gm_drum_kit_name, gm_instrument_emoji, track_fx, track_instrument_emoji,
    track_instrument_name, tuning_presets_for, InstrumentKind, Metadata, SongSection, Track,
    TrackEffectChange, CHORD_TEMPLATES, GM_DRUM_KEYS, GM_DRUM_KITS, GM_INSTRUMENTS,
    OPEN_STRING_TO_MIDI_NOTE, SCALE_TEMPLATES,
};
use crate::rbt_ext::{
    estimate_comment_bytes, normalize_hex_color, parse_hex_rgb, IntegrityStatus, MAX_COMMENT_BYTES,
};
use crate::tbt::{export_ascii_text, export_midi_bytes};
use crate::theme::{
    builtin_themes, AppOptions, MidiImportTuningMode, Theme, ThemeColors, UserTuningPreset,
};
use crate::ui::canvas::CanvasScrollState;
use egui::Context;
use egui_phosphor::regular as icon;
use midly::Smf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static LAST_COPIED_RGB: Mutex<Option<[u8; 3]>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackPropTab {
    Main,
    Tuning,
    Playback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuningNoteUpdateMode {
    Keep,
    ShiftFrets,
    MapToTuning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerChoice {
    PitchBend,
    Modulation,
    Pan,
    Reverb,
    Chorus,
}

impl ControllerChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::PitchBend => "Pitch Bend",
            Self::Modulation => "Modulation",
            Self::Pan => "Pan",
            Self::Reverb => "Reverb",
            Self::Chorus => "Chorus",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsTab {
    General,
    Colors,
    Play,
    MidiImport,
    Songs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperTab {
    Chord,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAction {
    None,
    SaveAndExit,
    DiscardAndExit,
    ConfirmSaveAll,
    CloseTabSaveAndClose(usize),
    CloseTabDiscardAndClose(usize),
    OpenEmbeddedSong(usize),
    CreateNewSong {
        spaces_per_bar: usize,
        num_bars: usize,
        tempo: u16,
    },
    SwitchFromRsynthToDefault {
        play_after: bool,
        current_track_only: bool,
        start_plain: usize,
        preserve_start_pos: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtrMode {
    Half32nd,
    Triplet,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportRowDest {
    Nothing,
    Existing(usize),
    NewTrack,
}

#[derive(Clone, Debug)]
pub struct ImportMidiRow {
    pub info: SmfTrackInfo,
    pub checked: bool,
    pub dest: ImportRowDest,
    pub import_fx: bool,
    pub new_track: Option<Track>,
}

#[derive(Clone, Debug)]
pub struct NewTrackEditorState {
    pub row_idx: usize,
    pub lock_drum_mode: bool,
    pub tab: TrackPropTab,
    pub draft: Track,
    pub selected_preset: String,
    pub selected_controller: ControllerChoice,
    pub save_as_open: bool,
    pub save_as_name: String,
}

#[derive(Clone, Debug)]
pub struct ImportMidiState {
    pub file_name: String,
    pub raw_bytes: Vec<u8>,
    pub rows: Vec<ImportMidiRow>,
    pub existing_placement: MidiExistingPlacement,
    pub editing_new_track: Option<NewTrackEditorState>,
    pub conflict_flash: Option<(usize, usize, Instant)>,
}

/// Name of the optional song data that Rabit and Downstroke share.
#[cfg(target_os = "macos")]
macro_rules! ext_label {
    ($suffix:literal) => {
        concat!("Extended", $suffix)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! ext_label {
    ($suffix:literal) => {
        concat!("Rabit Extended", $suffix)
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackEffectFocus {
    None,
    Tempo,
    Instrument,
    Volume,
    Controller,
    Pan,
    PitchBend,
    Reverb,
    Modulation,
    Chorus,
    ExtCc7,
    ExtCc11,
}

#[derive(Clone, Debug)]
pub enum ActiveDialog {
    None,
    TitleComments {
        meta: Metadata,
        sections: Vec<SongSection>,
        bpm_decimal_text: String,
        new_section_name: String,
        new_section_space: usize,
        new_section_color: String,
    },
    TrackProperties {
        track_idx: usize,
        is_new_track: bool,
        tab: TrackPropTab,
        draft: Track,
        selected_preset: String,
        selected_controller: ControllerChoice,
        save_as_open: bool,
        save_as_name: String,
        note_update_mode: TuningNoteUpdateMode,
        tuning_error: Option<String>,
    },
    TrackEffects {
        initial_focus: TrackEffectFocus,
        track_idx: usize,
        space_idx: usize,
        en_tempo: bool,
        tempo_val: u16,
        tap_open: bool,
        last_tap: Option<Instant>,
        tap_intervals: Vec<f64>,
        en_instr: bool,
        prog_val: u8,
        let_ring: bool,
        use_bank: bool,
        bank_val: u8,
        en_volume: bool,
        vol_val: u8,
        stroke_down: bool,
        stroke_up: bool,
        en_pitch_bend: bool,
        pb_val: i16,
        en_modulation: bool,
        mod_val: u8,
        en_pan: bool,
        pan_val: u8,
        en_reverb: bool,
        reverb_val: u8,
        en_chorus: bool,
        chorus_val: u8,
        en_ext_cc7: bool,
        ext_cc7_val: u8,
        en_ext_cc11: bool,
        ext_cc11_val: u8,
        en_ext_title: bool,
        ext_title_val: String,
        en_ext_color: bool,
        ext_color_val: String,
    },
    FadeSlide {
        fade_volume: bool,
        fade_pan: bool,
        fade_modulation: bool,
        fade_reverb: bool,
        fade_chorus: bool,
        fade_pitch_bend: bool,
        fade_ext_cc7: bool,
        fade_ext_cc11: bool,
        from_val: i32,
        to_val: i32,
        increase_res: bool,
        res_mult: u8,
        shape: FadeShape,
    },
    Tempo {
        bpm: u16,
        apply_initial: bool,
        last_tap: Option<Instant>,
        tap_intervals: Vec<f64>,
    },
    Options {
        tab: OptionsTab,
        draft: AppOptions,
        new_theme_name: String,
    },
    NewSong {
        spaces_per_bar: usize,
        num_bars: usize,
        tempo: u16,
    },
    MoveTracks,
    AddBars {
        num_bars: usize,
        spaces_per_bar: usize,
        at_end: bool,
    },
    RecreateBarLines {
        spaces_per_bar: usize,
    },
    GoToBar {
        bar: usize,
    },
    RepeatClose {
        count: u8,
    },
    Atr {
        mode: AtrMode,
        custom_num: u8,
        custom_den: u8,
    },
    Error(String),
    ChordScaleHelper {
        tab: HelperTab,
        root_fret: u8,
        chord_idx: usize,
        scale_idx: usize,
        start_visual_str: usize,
        step_spaces: usize,
    },
    ExportMidi {
        all_tracks: bool,
        include_muted: bool,
        include_bank_selects: bool,
        include_repeats: bool,
        default_file_name: String,
    },
    ExportText {
        all_tracks: bool,
        line_width: usize,
        break_at_bar: bool,
        preview: String,
    },
    TimeAtCursor,
    HelpShortcuts,
    ConfirmSaveAll {
        count: usize,
    },
    ConfirmCloseTab {
        tab_idx: usize,
        doc_name: String,
    },
    ConfirmExit {
        doc_name: String,
        dirty_count: usize,
    },
    #[cfg(not(target_os = "macos"))]
    RsynthNotDetected {
        current_track_only: bool,
        start_plain: usize,
        preserve_start_pos: bool,
    },
    /// macOS: the chosen CoreMIDI output is not connected.
    #[cfg(target_os = "macos")]
    MidiOutputUnavailable {
        port_name: String,
        current_track_only: bool,
        start_plain: usize,
        preserve_start_pos: bool,
    },
    PasteMismatchConfirm,
    ConversionWarning {
        title: String,
        out_of_bounds_count: usize,
        discarded_count: usize,
        details: Vec<String>,
    },
    ImportMidi(ImportMidiState),
    ExtendedFormatNotice {
        dont_show_again: bool,
        summary: String,
    },
    ExtIntegrityWarning {
        warning_lines: Vec<String>,
    },
}

impl Default for ActiveDialog {
    fn default() -> Self {
        Self::None
    }
}

pub fn render_active_dialog(
    ctx: &Context,
    dlg: &mut ActiveDialog,
    editor: &mut EditorState,
    options: &mut AppOptions,
    midi: &mut MidiEngine,
    scroll: &mut CanvasScrollState,
    logo_tex: Option<&egui::TextureHandle>,
) -> DialogAction {
    let mut close = false;
    let mut open_help_shortcuts = false;
    let mut next_error: Option<String> = None;
    let mut next_dialog: Option<ActiveDialog> = None;
    let mut dialog_action = DialogAction::None;

    match dlg {
        ActiveDialog::None => {}
        ActiveDialog::TitleComments {
            meta,
            sections,
            bpm_decimal_text,
            new_section_name,
            new_section_space,
            new_section_color,
        } => {
            egui::Window::new("Title & Song Information")
                .collapsible(false)
                .resizable(true)
                .default_width(520.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("title_comments_scroll")
                        .max_height(520.0)
                        .show(ui, |ui| {
                            if editor.song.ext_integrity_status == IntegrityStatus::Modified {
                                egui::Frame::group(ui.style())
                                    .stroke(egui::Stroke::new(
                                        1.2_f32,
                                        egui::Color32::from_rgb(245, 158, 11),
                                    ))
                                    .show(ui, |ui| {
                                        ui.horizontal_top(|ui| {
                                            ui.label(
                                                egui::RichText::new(icon::WARNING)
                                                    .color(egui::Color32::from_rgb(245, 158, 11)),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    "Layout changed outside this app: extended sections and track effects may be shifted.",
                                                )
                                                .wrap_mode(egui::TextWrapMode::Wrap),
                                            );
                                        });
                                        if ui.small_button("Re-anchor to current layout").clicked() {
                                            editor.song.ext_integrity_status =
                                                IntegrityStatus::Match;
                                            editor.song.ext_warnings.clear();
                                            editor.dirty = true;
                                            editor.status_notice = Some(
                                                "Extended data integrity re-anchored; will update on save."
                                                    .to_string(),
                                            );
                                        }
                                    });
                                ui.add_space(6.0);
                            }

                            egui::Grid::new("meta_grid")
                                .num_columns(2)
                                .spacing([10.0, 8.0])
                                .show(ui, |ui| {
                        ui.label("Title:");
                        ui.text_edit_singleline(&mut meta.title);
                        ui.end_row();
                        ui.label("Artist:");
                        ui.text_edit_singleline(&mut meta.artist);
                        ui.end_row();
                        ui.label("Album:");
                        ui.text_edit_singleline(&mut meta.album);
                        ui.end_row();
                        ui.label("Transcribed By:");
                        ui.text_edit_singleline(&mut meta.transcribed_by);
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                            let comment_max_h =
                                ui.text_style_height(&egui::TextStyle::Body) * 9.0 + 12.0;
                    ui.label("Comments:");
                            egui::ScrollArea::vertical()
                                .id_salt("native_comment_scroll")
                                .max_height(comment_max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut meta.comment)
                                            .desired_rows(3)
                                            .desired_width(f32::INFINITY),
                                    );
                                });

                            ui.add_space(10.0);
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.strong(ext_label!(" Metadata"));
                                ui.weak("(saved in .tbt comment; optional)");
                            });
                            ui.add_space(4.0);
                            egui::Grid::new("ext_meta_grid")
                                .num_columns(2)
                                .spacing([10.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Year:");
                                    ui.text_edit_singleline(&mut meta.ext_meta.year);
                                    ui.end_row();
                                    ui.label("Genre:");
                                    ui.text_edit_singleline(&mut meta.ext_meta.genre);
                                    ui.end_row();
                                    ui.label("URL:");
                                    ui.text_edit_singleline(&mut meta.ext_meta.url);
                                    ui.end_row();
                                    ui.label("Copyright:");
                                    ui.text_edit_singleline(&mut meta.ext_meta.copyright);
                                    ui.end_row();
                                    ui.label("Decimal BPM:");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(bpm_decimal_text)
                                                .desired_width(90.0)
                                                .hint_text(format!(
                                                    "{}",
                                                    editor.song.initial_tempo
                                                )),
                                        );
                                        ui.weak("Overrides integer BPM (30.0–500.0)");
                                    });
                                    ui.end_row();
                                });
                            ui.add_space(4.0);
                            ui.label("Extended Notes:");
                            egui::ScrollArea::vertical()
                                .id_salt("ext_notes_scroll")
                                .max_height(comment_max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut meta.ext_meta.notes)
                                            .desired_rows(2)
                                            .desired_width(f32::INFINITY),
                                    );
                                });

                            ui.add_space(10.0);
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.strong("Sections");
                                ui.weak("(markers shown along the top ruler)");
                            });
                            ui.add_space(4.0);
                            let mut remove_idx: Option<usize> = None;
                            let mut jump_space: Option<usize> = None;
                            let max_space = editor.song.plain_space_count;
                            for (idx, sec) in sections.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    let bar_num = editor.song.bar_number_for_plain(sec.space);
                                    ui.weak(format!("B{bar_num}"));
                                    ui.add(
                                        egui::DragValue::new(&mut sec.space)
                                            .range(0..=max_space)
                                            .prefix("sp "),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut sec.name)
                                            .desired_width(130.0),
                                    );
                                    let mut rgb = sec
                                        .color
                                        .as_deref()
                                        .and_then(parse_hex_rgb)
                                        .unwrap_or([99, 102, 241]);
                                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                                        sec.color =
                                            Some(format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]));
                                    }
                                    if sec.color.is_some()
                                        && ui
                                            .small_button("x")
                                            .on_hover_text("Clear section color")
                                            .clicked()
                                    {
                                        sec.color = None;
                                    }
                                    if ui.small_button("Jump").clicked() {
                                        jump_space = Some(sec.space);
                                    }
                                    if ui.small_button("Delete").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                });
                            }
                            if let Some(sp) = jump_space {
                                let ti = editor.cursor.track_idx;
                                let local_sp = editor
                                    .song
                                    .tracks
                                    .get(ti)
                                    .map_or(0, |t| t.plain_to_track_space(sp));
                                editor.set_cursor(ti, local_sp, editor.cursor.visual_string);
                                scroll.scroll_to_cursor = true;
                            }
                            if let Some(idx) = remove_idx {
                                sections.remove(idx);
                            }

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(new_section_name)
                                        .desired_width(130.0)
                                        .hint_text("Verse, Chorus..."),
                                );
                                ui.add(
                                    egui::DragValue::new(new_section_space)
                                        .range(0..=max_space)
                                        .prefix("sp "),
                                );
                                if ui.small_button("Use Cursor").clicked() {
                                    *new_section_space = editor
                                        .current_track()
                                        .map_or(0, |t| t.track_space_to_plain(editor.cursor.space_idx));
                                }
                                ui.add(
                                    egui::TextEdit::singleline(new_section_color)
                                        .desired_width(72.0)
                                        .hint_text("#RRGGBB"),
                                );
                                if ui.button("Add").clicked() {
                                    let trimmed = new_section_name.trim();
                                    if !trimmed.is_empty() {
                                        let norm_col = if new_section_color.trim().is_empty() {
                                            None
                                        } else {
                                            normalize_hex_color(new_section_color)
                                        };
                                        sections.push(SongSection {
                                            space: (*new_section_space).min(max_space),
                                            name: trimmed.to_string(),
                                            color: norm_col,
                                        });
                                        sections.sort_by_key(|s| s.space);
                                        new_section_name.clear();
                                        new_section_color.clear();
                                    }
                                }
                            });

                    ui.add_space(8.0);
                            let mut preview_song = editor.song.clone();
                            preview_song.metadata = meta.clone();
                            preview_song.metadata.ext_meta.bpm_decimal = bpm_decimal_text
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .filter(|v| v.is_finite() && (30.0..=500.0).contains(v));
                            preview_song.sections = sections.clone();
                            let est_bytes = estimate_comment_bytes(&preview_song);
                            let pct = (est_bytes as f64 / MAX_COMMENT_BYTES as f64) * 100.0;
                            let budget_col = if est_bytes > MAX_COMMENT_BYTES {
                                egui::Color32::from_rgb(239, 68, 68)
                            } else if pct > 80.0 {
                                egui::Color32::from_rgb(245, 158, 11)
                            } else {
                                ui.visuals().weak_text_color()
                            };
                            ui.label(
                                egui::RichText::new(format!(
                                    "Extended comment size: {est_bytes} / {MAX_COMMENT_BYTES} bytes ({pct:.1}%)"
                                ))
                                .small()
                                .color(budget_col),
                            );
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let parsed_bpm = if bpm_decimal_text.trim().is_empty() {
                                Ok(None)
                            } else {
                                match bpm_decimal_text.trim().parse::<f64>() {
                                    Ok(v) if v.is_finite() && (30.0..=500.0).contains(&v) => {
                                        Ok(Some(v))
                                    }
                                    _ => Err(
                                        "Decimal BPM must be a number between 30.0 and 500.0."
                                            .to_string(),
                                    ),
                                }
                            };
                            match parsed_bpm {
                                Err(err) => {
                                    next_error = Some(err);
                                }
                                Ok(dec_bpm) => {
                                    let mut next_meta = meta.clone();
                                    next_meta.ext_meta.bpm_decimal = dec_bpm;
                                    let mut next_sections: Vec<SongSection> = sections
                                        .iter()
                                        .filter(|s| !s.name.trim().is_empty())
                                        .cloned()
                                        .collect();
                                    next_sections.sort_by_key(|s| s.space);
                                    let uses_ext =
                                        !next_meta.ext_meta.is_empty() || !next_sections.is_empty();
                            editor.push_undo();
                                    editor.song.metadata = next_meta;
                                    editor.song.sections = next_sections;
                                    if uses_ext && !options.seen_extended_format_notice {
                                        next_dialog = Some(ActiveDialog::ExtendedFormatNotice {
                                            dont_show_again: false,
                                            summary: "Extended metadata or section markers have been added to this song.".to_string(),
                                        });
                                    } else {
                            close = true;
                        }
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::TrackProperties {
            track_idx,
            is_new_track,
            tab,
            draft,
            selected_preset,
            selected_controller,
            save_as_open,
            save_as_name,
            note_update_mode,
            tuning_error,
        } => {
            let ti = *track_idx;
            let title = if *is_new_track {
                format!("Add Track {}", ti + 1)
            } else {
                format!("Track {} Properties", ti + 1)
            };
            egui::Window::new(title)
                .collapsible(false)
                .resizable(true)
                .default_width(470.0)
                .show(ctx, |ui| {
                    render_track_properties_tabs(
                        ui,
                        "tp",
                        ti,
                        *is_new_track,
                        None,
                        tab,
                        draft,
                        selected_preset,
                        selected_controller,
                        save_as_open,
                        save_as_name,
                        Some(note_update_mode),
                        Some(tuning_error),
                        editor,
                        options,
                    );

                    if let Some(err) = tuning_error.as_deref() {
                        ui.add_space(6.0);
                        egui::Frame::group(ui.style())
                            .stroke(egui::Stroke::new(
                                1.2_f32,
                                egui::Color32::from_rgb(239, 68, 68),
                            ))
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.label(
                                        egui::RichText::new(icon::WARNING)
                                            .color(egui::Color32::from_rgb(245, 158, 11)),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(err)
                                                .color(egui::Color32::from_rgb(248, 113, 113)),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                });
                            });
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let color_valid = if let Some(raw_col) = draft.ext_color.clone() {
                                if raw_col.trim().is_empty() {
                                    draft.ext_color = None;
                                    true
                                } else if let Some(norm) = normalize_hex_color(&raw_col) {
                                    draft.ext_color = Some(norm);
                                    true
                                } else {
                                    *tuning_error = Some(format!(
                                        "Invalid Track Color \"{}\". Use #RRGGBB or leave blank.",
                                        raw_col.trim()
                                    ));
                                    false
                                }
                            } else {
                                true
                            };
                            let draft_uses_ext = draft
                                .ext_title
                                .as_deref()
                                .is_some_and(|s| !s.trim().is_empty())
                                || draft
                                    .ext_subtitle
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty())
                                || draft
                                    .ext_color
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty())
                                || draft.capo.is_some_and(|c| c > 0)
                                || draft.initial_cc7.is_some_and(|v| v != 127)
                                || draft.initial_cc11.is_some_and(|v| v != 127);
                            let mut queue_ext_notice =
                                draft_uses_ext && !options.seen_extended_format_notice;
                            if !color_valid {
                                queue_ext_notice = false;
                            } else if *is_new_track {
                                editor.insert_configured_track(draft.clone());
                                scroll.scroll_to_cursor = true;
                                close = true;
                            } else if ti < editor.song.tracks.len() {
                                let orig = editor.song.tracks[ti].clone();
                                let tuning_changed = orig.tuning != draft.tuning
                                    || orig.string_count != draft.string_count
                                    || orig.transpose_half_steps != draft.transpose_half_steps
                                    || orig.is_drum != draft.is_drum;

                                if !tuning_changed || *note_update_mode == TuningNoteUpdateMode::Keep {
                                editor.push_undo();
                                editor.song.tracks[ti] = draft.clone();
                                editor.clamp_cursor();
                            close = true;
                                } else if *note_update_mode == TuningNoteUpdateMode::ShiftFrets {
                                    let orig_sc = (orig.string_count as usize).clamp(1, 8);
                                    let new_sc = (draft.string_count as usize).clamp(1, 8);
                                    let limit = i32::from(draft.highest_note).clamp(1, 99);
                                    let mut lost_string_notes = 0usize;
                                    if orig_sc > new_sc {
                                        for sp in &orig.spaces {
                                            for &n in &sp.notes[new_sc..orig_sc] {
                                                if n >= 0x80 {
                                                    lost_string_notes += 1;
                                                }
                                            }
                                        }
                                    }

                                    let common_sc = orig_sc.min(new_sc);
                                    let mut deltas = [0i32; 8];
                                    for ls in 0..common_sc {
                                        deltas[ls] = i32::from(orig.open_string_midi(ls))
                                            - i32::from(draft.open_string_midi(ls));
                                    }

                                    let mut below_zero = 0usize;
                                    let mut above_limit = 0usize;
                                    for sp in &orig.spaces {
                                        for ls in 0..common_sc {
                                            if deltas[ls] == 0 {
                                                continue;
                                            }
                                            let n = sp.notes[ls];
                                            if n >= 0x80 {
                                                let shifted = i32::from(n - 0x80) + deltas[ls];
                                                if shifted < 0 {
                                                    below_zero += 1;
                                                } else if shifted > limit {
                                                    above_limit += 1;
                                                }
                                            }
                                        }
                                    }

                                    if lost_string_notes > 0 || below_zero > 0 || above_limit > 0 {
                                        let mut reasons = Vec::new();
                                        if below_zero > 0 {
                                            reasons.push(format!("{below_zero} note(s) would go below fret 0"));
                                        }
                                        if above_limit > 0 {
                                            reasons.push(format!(
                                                "{above_limit} note(s) would exceed the track fret limit ({limit})"
                                            ));
                                        }
                                        if lost_string_notes > 0 {
                                            reasons.push(format!(
                                                "{lost_string_notes} note(s) sit on removed string(s)"
                                            ));
                                        }
                                        *tuning_error = Some(format!(
                                            "Cannot change notes to match the new tuning cleanly: {}. Please choose another option or adjust the tuning.",
                                            reasons.join("; ")
                                        ));
                                    } else {
                                        let mut updated = draft.clone();
                                        for (dst_sp, src_sp) in
                                            updated.spaces.iter_mut().zip(orig.spaces.iter())
                                        {
                                            for ls in 0..common_sc {
                                                if deltas[ls] == 0 {
                                                    continue;
                                                }
                                                let n = src_sp.notes[ls];
                                                if n >= 0x80 {
                                                    let shifted =
                                                        (i32::from(n - 0x80) + deltas[ls]) as u8;
                                                    dst_sp.notes[ls] = 0x80 | shifted;
                                                }
                                            }
                                        }
                                        editor.push_undo();
                                        editor.song.tracks[ti] = updated;
                                        editor.clamp_cursor();
                                        close = true;
                                    }
                                } else {
                                    // TuningNoteUpdateMode::MapToTuning
                                    let mut retarget = retarget_clipboard_spaces(
                                        &orig.spaces,
                                        orig.string_count,
                                        &orig.tuning,
                                        orig.transpose_half_steps,
                                        orig.is_drum,
                                        draft,
                                    );
                                    for (dst_sp, src_sp) in
                                        retarget.spaces.iter_mut().zip(orig.spaces.iter())
                                    {
                                        dst_sp.atr = src_sp.atr;
                                    }
                                    let mut updated = draft.clone();
                                    updated.spaces = retarget.spaces;
                                    editor.push_undo();
                                    editor.song.tracks[ti] = updated;
                                    editor.clamp_cursor();

                                    if retarget.out_of_bounds_count > 0
                                        || retarget.discarded_count > 0
                                    {
                                        let mut details = Vec::new();
                                        if retarget.out_of_bounds_count > 0 {
                                            details.push(format!(
                                                "{} remapped note(s) exceeded track highest fret ({}), so fret boundaries were ignored.",
                                                retarget.out_of_bounds_count,
                                                draft.highest_note
                                            ));
                                        }
                                        if retarget.discarded_count > 0 {
                                            details.push(format!(
                                                "{} remapped note(s) could not fit cleanly on the new tuning and were discarded.",
                                                retarget.discarded_count
                                            ));
                                        }
                                        next_dialog = Some(ActiveDialog::ConversionWarning {
                                            title: "Tuning Remap Notice".to_string(),
                                            out_of_bounds_count: retarget.out_of_bounds_count,
                                            discarded_count: retarget.discarded_count,
                                            details,
                                        });
                                    } else {
                                        close = true;
                                    }
                                }
                            } else {
                                queue_ext_notice = false;
                                close = true;
                            }
                            if queue_ext_notice && next_dialog.is_none() && next_error.is_none() {
                                next_dialog = Some(ActiveDialog::ExtendedFormatNotice {
                                    dont_show_again: false,
                                    summary: "Extended track properties (title, subtitle, color, capo, or initial CC7/CC11) are now active on this track.".to_string(),
                                });
                                close = false;
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::TrackEffects {
            initial_focus,
            track_idx,
            space_idx,
            en_tempo,
            tempo_val,
            tap_open,
            last_tap,
            tap_intervals,
            en_instr,
            prog_val,
            let_ring,
            use_bank,
            bank_val,
            en_volume,
            vol_val,
            stroke_down,
            stroke_up,
            en_pitch_bend,
            pb_val,
            en_modulation,
            mod_val,
            en_pan,
            pan_val,
            en_reverb,
            reverb_val,
            en_chorus,
            chorus_val,
            en_ext_cc7,
            ext_cc7_val,
            en_ext_cc11,
            ext_cc11_val,
            en_ext_title,
            ext_title_val,
            en_ext_color,
            ext_color_val,
        } => {
            let ti = *track_idx;
            let sp = *space_idx;
            let is_ch10 = editor.song.compute_midi_channel_map().get(ti).copied() == Some(9);

            let mut focus_req = std::mem::replace(initial_focus, TrackEffectFocus::None);
            if focus_req == TrackEffectFocus::None && !ctx.wants_keyboard_input() {
                let jump = ctx.input(|i| {
                    if i.modifiers.ctrl || i.modifiers.command || i.modifiers.alt {
                        return TrackEffectFocus::None;
                    }
                    if i.key_pressed(egui::Key::T) {
                        TrackEffectFocus::Tempo
                    } else if i.key_pressed(egui::Key::I) {
                        TrackEffectFocus::Instrument
                    } else if i.key_pressed(egui::Key::V) {
                        TrackEffectFocus::Volume
                    } else if i.key_pressed(egui::Key::P) {
                        TrackEffectFocus::Pan
                    } else if i.key_pressed(egui::Key::B) {
                        TrackEffectFocus::PitchBend
                    } else if i.key_pressed(egui::Key::R) {
                        TrackEffectFocus::Reverb
                    } else if i.key_pressed(egui::Key::M) {
                        TrackEffectFocus::Modulation
                    } else if i.key_pressed(egui::Key::C) {
                        TrackEffectFocus::Chorus
                    } else if i.key_pressed(egui::Key::L) {
                        TrackEffectFocus::ExtCc7
                    } else if i.key_pressed(egui::Key::E) {
                        TrackEffectFocus::ExtCc11
                    } else {
                        TrackEffectFocus::None
                    }
                });
                if jump != TrackEffectFocus::None {
                    focus_req = jump;
                }
            }
            match focus_req {
                TrackEffectFocus::Tempo => *en_tempo = true,
                TrackEffectFocus::Instrument => *en_instr = true,
                TrackEffectFocus::Volume => *en_volume = true,
                TrackEffectFocus::Pan => *en_pan = true,
                TrackEffectFocus::PitchBend => *en_pitch_bend = true,
                TrackEffectFocus::Reverb => *en_reverb = true,
                TrackEffectFocus::Modulation => *en_modulation = true,
                TrackEffectFocus::Chorus => *en_chorus = true,
                TrackEffectFocus::ExtCc7 => *en_ext_cc7 = true,
                TrackEffectFocus::ExtCc11 => *en_ext_cc11 = true,
                TrackEffectFocus::Controller | TrackEffectFocus::None => {}
            }

            let had_kb_input = ctx.wants_keyboard_input();
            let enter_pressed = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let mut any_input_confirmed = false;

            egui::Window::new(format!("Create Track Effects — Track {} Space {}", ti + 1, sp + 1))
                .collapsible(false)
                .resizable(true)
                .default_width(690.0)
                .show(ctx, |ui| {
                    ui.columns(2, |cols| {
                        // Left column: General
                        cols[0].strong("General");
                        cols[0].separator();
                        cols[0].add_space(4.0);

                        cols[0].horizontal(|ui| {
                            checkbox(ui, en_tempo, "Tempo (T):");
                            let r = ui.add_enabled(
                                *en_tempo,
                                egui::DragValue::new(tempo_val).range(30..=500),
                            );
                            if focus_req == TrackEffectFocus::Tempo {
                                r.request_focus();
                            }
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                            if ui.add_enabled(*en_tempo, egui::Button::new("Tap...")).clicked() {
                                *tap_open = !*tap_open;
                            }
                        });
                        if *en_tempo && *tap_open {
                            cols[0].horizontal(|ui| {
                                ui.add_space(22.0);
                                if ui.button("Tap Tempo").clicked() {
                                    let now = Instant::now();
                                    if let Some(prev) = *last_tap {
                                        let dt = now.duration_since(prev).as_secs_f64();
                                        if dt > 2.0 {
                                            tap_intervals.clear();
                                        } else if dt > 0.12 {
                                            tap_intervals.push(dt);
                                            if tap_intervals.len() > 8 {
                                                tap_intervals.remove(0);
                                            }
                                            let avg = tap_intervals.iter().sum::<f64>()
                                                / tap_intervals.len() as f64;
                                            *tempo_val = (60.0 / avg).round().clamp(30.0, 500.0) as u16;
                                        }
                                    }
                                    *last_tap = Some(now);
                                }
                                if ui.small_button("Reset").clicked() {
                                    *last_tap = None;
                                    tap_intervals.clear();
                                }
                            });
                        }

                        cols[0].add_space(4.0);
                        cols[0].horizontal(|ui| {
                            checkbox(ui, en_instr, "Instrument (I):");
                            let cur_em = if is_ch10 {
                                gm_drum_kit_emoji(*prog_val)
                            } else {
                                gm_instrument_emoji(*prog_val)
                            };
                            let cur_n = if is_ch10 {
                                gm_drum_kit_name(*prog_val).unwrap_or("Custom Drum Kit")
                            } else {
                                GM_INSTRUMENTS
                                    .get(*prog_val as usize)
                                    .copied()
                                    .unwrap_or("Instrument")
                            };
                            let combo_resp = ui
                                .add_enabled_ui(*en_instr, |ui| {
                                egui::ComboBox::from_id_salt("fx_prog_combo")
                                    .width(205.0)
                                    .selected_text(format!("{cur_em} {}: {cur_n}", *prog_val))
                                    .show_ui(ui, |ui| {
                                        if is_ch10 {
                                            for &(i, n) in GM_DRUM_KITS {
                                                let em = gm_drum_kit_emoji(i);
                                                ui.selectable_value(prog_val, i, format!("{em} {i}: {n}"));
                                            }
                                        } else {
                                            for (i, n) in GM_INSTRUMENTS.iter().enumerate() {
                                                let em = gm_instrument_emoji(i as u8);
                                                ui.selectable_value(prog_val, i as u8, format!("{em} {i}: {n}"));
                                            }
                                        }
                                        })
                                        .response
                                })
                                .inner;
                            if focus_req == TrackEffectFocus::Instrument {
                                combo_resp.request_focus();
                            }
                        });
                        cols[0].horizontal(|ui| {
                            ui.add_space(22.0);
                            ui.add_enabled(*en_instr, egui::Checkbox::new(let_ring, "Let Notes Ring"));
                        });
                        cols[0].horizontal(|ui| {
                            ui.add_space(22.0);
                            ui.add_enabled(*en_instr, egui::Checkbox::new(use_bank, "Select Bank:"));
                            let r = ui.add_enabled(
                                *en_instr && *use_bank,
                                egui::DragValue::new(bank_val).range(0..=127),
                            );
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                        });

                        cols[0].add_space(6.0);
                        cols[0].horizontal(|ui| {
                            checkbox(ui, en_volume, "Volume (V):");
                            ui.add_enabled(
                                *en_volume,
                                egui::Slider::new(vol_val, 0..=127).show_value(false),
                            );
                            let r = ui.add_enabled(
                                *en_volume,
                                egui::DragValue::new(vol_val).range(0..=127),
                            );
                            if focus_req == TrackEffectFocus::Volume {
                                r.request_focus();
                            }
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                        });

                        cols[0].add_space(6.0);
                        if cols[0].checkbox(stroke_down, "Stroke Down").changed() && *stroke_down {
                            *stroke_up = false;
                        }
                        if cols[0].checkbox(stroke_up, "Stroke Up").changed() && *stroke_up {
                            *stroke_down = false;
                        }

                        // Right column: MIDI Controllers
                        cols[1].strong("MIDI Controllers");
                        cols[1].separator();
                        cols[1].add_space(4.0);

                        egui::Grid::new("fx_ctrl_grid")
                            .num_columns(3)
                            .spacing([8.0, 10.0])
                            .show(&mut cols[1], |ui| {
                                checkbox(ui, en_pitch_bend, "Pitch Bend (B):");
                                ui.add_enabled(
                                    *en_pitch_bend,
                                    egui::Slider::new(pb_val, -2400..=2400).show_value(false),
                                );
                                let r = ui.add_enabled(
                                    *en_pitch_bend,
                                    egui::DragValue::new(pb_val).range(-2400..=2400),
                                );
                                if focus_req == TrackEffectFocus::PitchBend {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                checkbox(ui, en_modulation, "Modulation (M):");
                                ui.add_enabled(
                                    *en_modulation,
                                    egui::Slider::new(mod_val, 0..=127).show_value(false),
                                );
                                let r = ui.add_enabled(
                                    *en_modulation,
                                    egui::DragValue::new(mod_val).range(0..=127),
                                );
                                if focus_req == TrackEffectFocus::Modulation {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                checkbox(ui, en_pan, "Pan (P):");
                                ui.add_enabled(
                                    *en_pan,
                                    egui::Slider::new(pan_val, 0..=127).show_value(false),
                                );
                                let r = ui.add_enabled(
                                    *en_pan,
                                    egui::DragValue::new(pan_val).range(0..=127),
                                );
                                if focus_req == TrackEffectFocus::Pan
                                    || focus_req == TrackEffectFocus::Controller
                                {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                checkbox(ui, en_reverb, "Reverb (R):");
                                ui.add_enabled(
                                    *en_reverb,
                                    egui::Slider::new(reverb_val, 0..=127).show_value(false),
                                );
                                let r = ui.add_enabled(
                                    *en_reverb,
                                    egui::DragValue::new(reverb_val).range(0..=127),
                                );
                                if focus_req == TrackEffectFocus::Reverb {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                checkbox(ui, en_chorus, "Chorus (C):");
                                ui.add_enabled(
                                    *en_chorus,
                                    egui::Slider::new(chorus_val, 0..=127).show_value(false),
                                );
                                let r = ui.add_enabled(
                                    *en_chorus,
                                    egui::DragValue::new(chorus_val).range(0..=127),
                                );
                                if focus_req == TrackEffectFocus::Chorus {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();
                            });
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.strong(ext_label!(""));
                        ui.weak("(corner pip & subtle tint below track; ignored by original TabIt)");
                    });
                    ui.add_space(4.0);
                    egui::Grid::new("fx_ext_grid")
                        .num_columns(3)
                        .spacing([8.0, 8.0])
                        .show(ui, |ui| {
                            ui.checkbox(en_ext_cc7, "Track Volume (CC7) [L]:");
                            ui.add_enabled(
                                *en_ext_cc7,
                                egui::Slider::new(ext_cc7_val, 0..=127).show_value(false),
                            );
                            let r = ui.add_enabled(
                                *en_ext_cc7,
                                egui::DragValue::new(ext_cc7_val).range(0..=127),
                            );
                            if focus_req == TrackEffectFocus::ExtCc7 {
                                r.request_focus();
                            }
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                            ui.end_row();

                            ui.checkbox(en_ext_cc11, "Expression (CC11) [E]:");
                            ui.add_enabled(
                                *en_ext_cc11,
                                egui::Slider::new(ext_cc11_val, 0..=127).show_value(false),
                            );
                            let r = ui.add_enabled(
                                *en_ext_cc11,
                                egui::DragValue::new(ext_cc11_val).range(0..=127),
                            );
                            if focus_req == TrackEffectFocus::ExtCc11 {
                                r.request_focus();
                            }
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                            ui.end_row();

                            ui.checkbox(en_ext_title, "Track Title Change [N]:");
                            let r = ui.add_enabled(
                                *en_ext_title,
                                egui::TextEdit::singleline(ext_title_val)
                                    .desired_width(180.0)
                                    .hint_text("blank = revert to default"),
                            );
                            if enter_pressed && r.lost_focus() {
                                any_input_confirmed = true;
                            }
                            ui.weak("");
                            ui.end_row();

                            ui.checkbox(en_ext_color, "Track Color Change [K]:");
                            ui.horizontal(|ui| {
                                let mut rgb = parse_hex_rgb(ext_color_val)
                                    .unwrap_or([99, 102, 241]);
                                ui.add_enabled_ui(*en_ext_color, |ui| {
                                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                                        *ext_color_val = format!(
                                            "#{:02X}{:02X}{:02X}",
                                            rgb[0], rgb[1], rgb[2]
                                        );
                                    }
                                    let r = ui.add(
                                        egui::TextEdit::singleline(ext_color_val)
                                            .desired_width(82.0)
                                            .hint_text("#RRGGBB"),
                                    );
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    if ui
                                        .small_button("Revert")
                                        .on_hover_text("Revert to track default color")
                                        .clicked()
                                    {
                                        ext_color_val.clear();
                                    }
                                });
                            });
                            ui.weak("");
                            ui.end_row();
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        let ok_resp = ui.button("OK");
                        if enter_pressed
                            && !ctx.wants_keyboard_input()
                            && (any_input_confirmed || had_kb_input)
                        {
                            ok_resp.request_focus();
                        }
                        if ok_resp.clicked() {
                            let parsed_ext_color = if *en_ext_color
                                && !ext_color_val.trim().is_empty()
                            {
                                match normalize_hex_color(ext_color_val) {
                                    Some(c) => Ok(Some(c)),
                                    None => Err(format!(
                                        "Invalid hex color \"{}\". Use #RRGGBB (or leave blank to revert).",
                                        ext_color_val.trim()
                                    )),
                                }
                            } else if *en_ext_color {
                                Ok(Some(String::new()))
                            } else {
                                Ok(None)
                            };

                            match parsed_ext_color {
                                Err(err) => {
                                    next_error = Some(err);
                                }
                                Ok(ext_col_opt) => {
                            let mut list = Vec::new();
                            if *en_tempo {
                                list.push(TrackEffectChange {
                                    id: track_fx::TEMPO,
                                    value: (*tempo_val).clamp(30, 500),
                                });
                            }
                            if *en_instr {
                                let dont_ring = !*let_ring;
                                let value = (if *use_bank { 0x8000 } else { 0 })
                                    | (((*bank_val & 0x7F) as u16) << 8)
                                    | (if dont_ring { 0x80 } else { 0 })
                                    | ((*prog_val & 0x7F) as u16);
                                list.push(TrackEffectChange {
                                    id: track_fx::INSTRUMENT,
                                    value,
                                });
                            }
                            if *en_volume {
                                list.push(TrackEffectChange {
                                    id: track_fx::VOLUME,
                                    value: *vol_val as u16,
                                });
                            }
                            if *stroke_down {
                                list.push(TrackEffectChange {
                                    id: track_fx::STROKE_DOWN,
                                    value: 0,
                                });
                            } else if *stroke_up {
                                list.push(TrackEffectChange {
                                    id: track_fx::STROKE_UP,
                                    value: 0,
                                });
                            }
                            if *en_pitch_bend {
                                list.push(TrackEffectChange {
                                    id: track_fx::PITCH_BEND,
                                    value: *pb_val as u16,
                                });
                            }
                            if *en_modulation {
                                list.push(TrackEffectChange {
                                    id: track_fx::MODULATION,
                                    value: *mod_val as u16,
                                });
                            }
                            if *en_pan {
                                list.push(TrackEffectChange {
                                    id: track_fx::PAN,
                                    value: *pan_val as u16,
                                });
                            }
                            if *en_reverb {
                                list.push(TrackEffectChange {
                                    id: track_fx::REVERB,
                                    value: *reverb_val as u16,
                                });
                            }
                            if *en_chorus {
                                list.push(TrackEffectChange {
                                    id: track_fx::CHORUS,
                                    value: *chorus_val as u16,
                                });
                            }
                            editor.set_track_effects_at(ti, sp, list);
                                    let used_ext = *en_ext_cc7
                                        || *en_ext_cc11
                                        || *en_ext_title
                                        || *en_ext_color;
                                    if let Some(tr) = editor.song.tracks.get_mut(ti) {
                                        let plain = tr.track_space_to_plain(sp);
                                        if *en_ext_cc7 {
                                            tr.ext_cc7.insert(plain, (*ext_cc7_val).min(127));
                                            editor.last_track_fx_id = Some(track_fx::EXT_CC7);
                                        } else {
                                            tr.ext_cc7.remove(&plain);
                                        }
                                        if *en_ext_cc11 {
                                            tr.ext_cc11.insert(plain, (*ext_cc11_val).min(127));
                                            editor.last_track_fx_id = Some(track_fx::EXT_CC11);
                                        } else {
                                            tr.ext_cc11.remove(&plain);
                                        }
                                        if *en_ext_title {
                                            tr.ext_titles
                                                .insert(plain, ext_title_val.trim().to_string());
                                            editor.last_track_fx_id = Some(track_fx::EXT_TITLE);
                                        } else {
                                            tr.ext_titles.remove(&plain);
                                        }
                                        if let Some(c) = ext_col_opt {
                                            tr.ext_colors.insert(plain, c);
                                            editor.last_track_fx_id = Some(track_fx::EXT_COLOR);
                                        } else {
                                            tr.ext_colors.remove(&plain);
                                        }
                                    }
                                    if used_ext && !options.seen_extended_format_notice {
                                        next_dialog = Some(ActiveDialog::ExtendedFormatNotice {
                                            dont_show_again: false,
                                            summary: "Extended track effects (CC7, CC11, title change, or color change) were applied at this space.".to_string(),
                                        });
                                    } else {
                            close = true;
                        }
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::FadeSlide {
            fade_volume,
            fade_pan,
            fade_modulation,
            fade_reverb,
            fade_chorus,
            fade_pitch_bend,
            fade_ext_cc7,
            fade_ext_cc11,
            from_val,
            to_val,
            increase_res,
            res_mult,
            shape,
        } => {
            egui::Window::new("Fade / Slide Track Effect")
                .collapsible(false)
                .resizable(false)
                .default_width(450.0)
                .show(ctx, |ui| {
                    let has_atr = editor.selection_contains_atr();
                    if has_atr {
                        *increase_res = false;
                    }

                    ui.horizontal_top(|ui| {
                        // Left Column: Fade target checkboxes
                        ui.vertical(|ui| {
                            ui.set_width(170.0);
                            ui.strong("Fade:");
                            ui.add_space(4.0);
                            let mut cc_changed = false;
                            cc_changed |= checkbox(ui, fade_volume, "Volume").changed();
                            cc_changed |= checkbox(ui, fade_pan, "Pan").changed();
                            cc_changed |= checkbox(ui, fade_modulation, "Modulation").changed();
                            cc_changed |= checkbox(ui, fade_reverb, "Reverb").changed();
                            cc_changed |= checkbox(ui, fade_chorus, "Chorus").changed();
                            ui.add_space(2.0);
                            ui.separator();
                            ui.weak(ext_label!(""));
                            cc_changed |=
                                checkbox(ui, fade_ext_cc7, "Track Volume (CC7)").changed();
                            cc_changed |=
                                checkbox(ui, fade_ext_cc11, "Expression (CC11)").changed();
                            if cc_changed
                                && (*fade_volume
                                    || *fade_pan
                                    || *fade_modulation
                                    || *fade_reverb
                                    || *fade_chorus
                                    || *fade_ext_cc7
                                    || *fade_ext_cc11)
                            {
                                *fade_pitch_bend = false;
                                *from_val = (*from_val).clamp(0, 127);
                                *to_val = (*to_val).clamp(0, 127);
                            }

                            ui.add_space(2.0);
                            ui.separator();
                            if checkbox(ui, fade_pitch_bend, "Pitch Bend").changed() && *fade_pitch_bend
                            {
                                *fade_volume = false;
                                *fade_pan = false;
                                *fade_modulation = false;
                                *fade_reverb = false;
                                *fade_chorus = false;
                                *fade_ext_cc7 = false;
                                *fade_ext_cc11 = false;
                            }
                        });

                        ui.add_space(16.0);

                        // Right Column: From -> To, Increase Resolution by, Shape
                        ui.vertical(|ui| {
                            let val_range = if *fade_pitch_bend {
                                -2400..=2400
                            } else {
                                0..=127
                            };
                            let drag_speed = if *fade_pitch_bend { 50.0 } else { 0.5 };
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.strong("From:");
                                    let from_resp = ui.add(
                                        egui::DragValue::new(from_val)
                                            .range(val_range.clone())
                                            .speed(drag_speed),
                                    );
                                    if *fade_pitch_bend && from_resp.drag_stopped() {
                                        *from_val = ((*from_val as f32 / 50.0).round() as i32 * 50)
                                            .clamp(-2400, 2400);
                                    }
                                });
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("->").strong());
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.strong("To:");
                                    let to_resp = ui.add(
                                        egui::DragValue::new(to_val)
                                            .range(val_range)
                                            .speed(drag_speed),
                                    );
                                    if *fade_pitch_bend && to_resp.drag_stopped() {
                                        *to_val = ((*to_val as f32 / 50.0).round() as i32 * 50)
                                            .clamp(-2400, 2400);
                                    }
                                });
                            });

                            ui.add_space(10.0);
                            let res_cb = ui
                                .add_enabled(
                                    !has_atr,
                                    egui::Checkbox::new(increase_res, "Increase Resolution by:"),
                                )
                                .on_hover_text(
                                    "Creates an Alternate-Time Region subdividing the selection for smoother steps",
                                )
                                .on_disabled_hover_text(
                                    "Disabled because selection already contains an Alternate-Time Region",
                                );
                            let _ = res_cb;
                            ui.horizontal(|ui| {
                                ui.add_enabled(
                                    *increase_res && !has_atr,
                                    egui::Slider::new(res_mult, 2..=10).show_value(false),
                                );
                                ui.add_enabled(
                                    *increase_res && !has_atr,
                                    egui::DragValue::new(res_mult).range(2..=10).suffix("x"),
                                );
                            });

                            ui.add_space(10.0);
                            ui.strong("Shape:");
                            ui.horizontal(|ui| {
                                radio_value(ui, shape, FadeShape::Linear, "Linear")
                                    .on_hover_text("Constant rate of change from start to end");
                                radio_value(ui, shape, FadeShape::Accel, "Accel")
                                    .on_hover_text("Starts gradually and changes faster toward the end");
                                radio_value(ui, shape, FadeShape::Decel, "Decel")
                                    .on_hover_text("Changes quickly at first and eases smoothly into the end");
                            });
                        });
                    });

                    ui.add_space(8.0);
                    ui.separator();
                    let any_selected = *fade_volume
                        || *fade_pan
                        || *fade_modulation
                        || *fade_reverb
                        || *fade_chorus
                        || *fade_ext_cc7
                        || *fade_ext_cc11
                        || *fade_pitch_bend;
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(any_selected, egui::Button::new("OK"))
                            .clicked()
                        {
                            let mut ids = Vec::new();
                            let used_ext = *fade_ext_cc7 || *fade_ext_cc11;
                            if *fade_pitch_bend {
                                ids.push(track_fx::PITCH_BEND);
                            } else {
                                if *fade_volume {
                                    ids.push(track_fx::VOLUME);
                                }
                                if *fade_pan {
                                    ids.push(track_fx::PAN);
                                }
                                if *fade_modulation {
                                    ids.push(track_fx::MODULATION);
                                }
                                if *fade_reverb {
                                    ids.push(track_fx::REVERB);
                                }
                                if *fade_chorus {
                                    ids.push(track_fx::CHORUS);
                                }
                                if *fade_ext_cc7 {
                                    ids.push(track_fx::EXT_CC7);
                                }
                                if *fade_ext_cc11 {
                                    ids.push(track_fx::EXT_CC11);
                                }
                            }
                            let res = if *increase_res && !has_atr {
                                Some(*res_mult)
                            } else {
                                None
                            };
                            match editor.apply_fade_slide(&ids, *from_val, *to_val, res, *shape) {
                                Ok(()) => {
                                    if used_ext && !options.seen_extended_format_notice {
                                        next_dialog = Some(ActiveDialog::ExtendedFormatNotice {
                                            dont_show_again: false,
                                            summary: "Extended CC7/CC11 fade/slide automation was applied to the selection.".to_string(),
                                        });
                                    } else {
                                        close = true;
                                    }
                                }
                                Err(err) => next_error = Some(err),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::Tempo {
            bpm,
            apply_initial,
            last_tap,
            tap_intervals,
        } => {
            egui::Window::new("Tempo & Tap Tempo")
                .collapsible(false)
                .default_width(340.0)
                .show(ctx, |ui| {
                    ui.label("Tempo (BPM):");
                    ui.add(egui::Slider::new(bpm, 30..=500));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Tap Tempo (Click Repeatedly)").clicked() {
                            let now = Instant::now();
                            if let Some(prev) = *last_tap {
                                let dt = now.duration_since(prev).as_secs_f64();
                                if dt > 2.0 {
                                    tap_intervals.clear();
                                } else if dt > 0.12 {
                                    tap_intervals.push(dt);
                                    if tap_intervals.len() > 8 {
                                        tap_intervals.remove(0);
                                    }
                                    let avg = tap_intervals.iter().sum::<f64>() / tap_intervals.len() as f64;
                                    *bpm = (60.0 / avg).round().clamp(30.0, 500.0) as u16;
                                }
                            }
                            *last_tap = Some(now);
                        }
                        if ui.small_button("Reset Taps").clicked() {
                            *last_tap = None;
                            tap_intervals.clear();
                        }
                    });
                    ui.add_space(6.0);
                    radio_value(ui, apply_initial, true, "Update Song Initial Tempo");
                    radio_value(ui, apply_initial, false, "Insert Tempo Effect at Cursor");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Apply").clicked() {
                            if *apply_initial {
                                editor.push_undo();
                                editor.song.initial_tempo = (*bpm).clamp(30, 500);
                            } else {
                                editor.add_or_update_track_effect(TrackEffectChange {
                                    id: track_fx::TEMPO,
                                    value: (*bpm).clamp(30, 500),
                                });
                            }
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::Options {
            tab,
            draft,
            new_theme_name,
        } => {
            egui::Window::new("Downstroke Settings & About")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal_top(|ui| {
                        // Left Pane: Settings Tabs
                        let left_resp = ui.vertical(|ui| {
                            ui.set_width(535.0);
                            ui.horizontal(|ui| {
                                ui.selectable_value(tab, OptionsTab::General, "General");
                                ui.selectable_value(tab, OptionsTab::Colors, "Colors & Themes");
                                ui.selectable_value(tab, OptionsTab::Play, "Playback");
                                ui.selectable_value(tab, OptionsTab::MidiImport, "MIDI Import");
                                ui.selectable_value(tab, OptionsTab::Songs, "Songs");
                            });
                            ui.separator();

                            match tab {
                                OptionsTab::General => {
                                    ui.strong("Help");
                                    ui.separator();
                                    if ui
                                        .button(format!(
                                            "{}  Keyboard Shortcuts & Effects Guide...",
                                            icon::QUESTION
                                        ))
                                        .clicked()
                                    {
                                        open_help_shortcuts = true;
                                    }
                                    ui.add_space(8.0);

                                    ui.strong("Behavior & Display");
                                    ui.separator();
                                    checkbox(ui, &mut draft.scroll_bar_at_a_time, "Scroll a bar at a time");
                                    checkbox(
                                        ui,
                                        &mut draft.mouse_wheel_vertical,
                                        "Mouse wheel scrolls vertically instead of horizontally",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.draw_numbers_transparently,
                                        "Draw fret numbers transparently over staff lines",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.always_keep_tuning_visible,
                                        "Always keep tuning gutter visible",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.hide_cursor_while_playing,
                                        "Hide editing cursor during playback",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.highlight_notes_during_playback,
                                        "Highlight played notes during playback",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.display_moving_bar_during_playback,
                                        "Display moving playhead bar during playback",
                                    );
                                    checkbox(
                                        ui,
                                        &mut draft.rewind_on_stop,
                                        "Rewind cursor when stopping playback",
                                    );
                                    #[cfg(not(target_os = "macos"))]
                                    {
                                    ui.add_space(4.0);
                                    ui.strong("Display Toolbar as:");
                                    ui.radio_value(
                                        &mut draft.modern_toolbar,
                                        false,
                                        "Original TabIt",
                                    );
                                    ui.indent("opt_orig_toolbar_labels", |ui| {
                                        ui.add_enabled(
                                            !draft.modern_toolbar,
                                            egui::Checkbox::new(
                                        &mut draft.display_toolbar_labels,
                                                "With icon labels",
                                            ),
                                        );
                                    });
                                    ui.radio_value(
                                        &mut draft.modern_toolbar,
                                        true,
                                        "Modern Rabit",
                                    );
                                    }
                                    #[cfg(target_os = "macos")]
                                    checkbox(
                                        ui,
                                        &mut draft.display_toolbar_labels,
                                        "Display toolbar icon labels",
                                    );
                                    #[cfg(target_os = "macos")]
                                    checkbox(ui,
                                        &mut draft.show_window_menus,
                                        "Show menus in a strip below the title bar",
                                    );
                                    ui.separator();
                                    checkbox(
                                        ui,
                                        &mut draft.debug,
                                        "Debug mode: dump .tbt binary diagnostics to debug/ on Open & Save",
                                    );
                                }
                                OptionsTab::Colors => {
                                    ui.horizontal(|ui| {
                                        ui.label("Theme:");
                                        egui::ComboBox::from_id_salt("opt_theme_sel")
                                            .selected_text(&draft.active_theme_name)
                                            .show_ui(ui, |ui| {
                                                for t in &draft.themes {
                                                    ui.selectable_value(
                                                        &mut draft.active_theme_name,
                                                        t.name.clone(),
                                                        &t.name,
                                                    );
                                                }
                                            });
                                        let is_builtin = draft
                                            .themes
                                            .iter()
                                            .find(|t| t.name == draft.active_theme_name)
                                            .is_none_or(|t| t.built_in);
                                        if is_builtin {
                                            if ui.small_button("Reset Built-in").clicked() {
                                                if let Some(factory) = builtin_themes()
                                                    .into_iter()
                                                    .find(|bt| bt.name == draft.active_theme_name)
                                                {
                                                    if let Some(cur) = draft
                                                        .themes
                                                        .iter_mut()
                                                        .find(|t| t.name == draft.active_theme_name)
                                                    {
                                                        *cur = factory;
                                                    }
                                                }
                                            }
                                        } else if ui.small_button("Delete Theme").clicked() {
                                            let del = draft.active_theme_name.clone();
                                            draft.themes.retain(|t| t.name != del);
                                            draft.active_theme_name = crate::theme::DEFAULT_THEME_NAME.to_string();
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        ui.text_edit_singleline(new_theme_name);
                                        if ui.button("Create Custom Copy").clicked() {
                                            let name = if new_theme_name.trim().is_empty() {
                                                format!("Custom {}", draft.themes.len() + 1)
                                            } else {
                                                new_theme_name.trim().to_string()
                                            };
                                            let base = draft
                                                .active_theme()
                                                .cloned()
                                                .unwrap_or_else(|| builtin_themes().remove(0));
                                            if let Some(existing) =
                                                draft.themes.iter_mut().find(|t| t.name == name)
                                            {
                                                existing.colors = base.colors;
                                                existing.font_normal_size = base.font_normal_size;
                                                existing.font_small_size = base.font_small_size;
                                                existing.horizontal_padding = base.horizontal_padding;
                                                existing.draw_track_effect_box = base.draw_track_effect_box;
                                                existing.show_subdivision_lines = base.show_subdivision_lines;
                                                existing.built_in = false;
                                            } else {
                                                draft.themes.push(Theme {
                                                    name: name.clone(),
                                                    built_in: false,
                                                    colors: base.colors,
                                                    font_normal_size: base.font_normal_size,
                                                    font_small_size: base.font_small_size,
                                                    horizontal_padding: base.horizontal_padding,
                                                    draw_track_effect_box: base.draw_track_effect_box,
                                                    show_subdivision_lines: base.show_subdivision_lines,
                                                });
                                            }
                                            draft.active_theme_name = name;
                                            new_theme_name.clear();
                                        }
                                    });

                                    #[cfg(not(target_os = "macos"))]
                                    ui.weak("Themes (colors, fonts, padding) save individually to %APPDATA%\\rabit\\themes\\.");
                                    #[cfg(target_os = "macos")]
                                    ui.weak("Themes (colors, fonts, padding) save individually to ~/Library/Application Support/Downstroke/themes/.");
                                    ui.separator();

                                    if let Some(active) = draft
                                        .themes
                                        .iter_mut()
                                        .find(|t| t.name == draft.active_theme_name)
                                    {
                                        ui.horizontal_top(|ui| {
                                            // Color Swatches
                                            let colors_resp = ui.vertical(|ui| {
                                                ui.set_width(256.0);
                                                let c = &mut active.colors;
                                                egui::Grid::new("color_pickers")
                                                    .num_columns(2)
                                                    .spacing([8.0, 4.0])
                                                    .show(ui, |ui| {
                                                        color_row(ctx, ui, editor, "Canvas Background", &mut c.background);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "String Lines", &mut c.lines);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Bar Lines", &mut c.bar_lines);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Tuning Text", &mut c.tuning_text);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Fret Numbers", &mut c.numbers);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "String Effects / (Soft)", &mut c.effects);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Track Effects", &mut c.track_effects);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Blank Line Text", &mut c.blank_line_text);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Playback Highlight", &mut c.note_highlight);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Playback Line", &mut c.playback_line);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Accent / Selection", &mut c.accent);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Chrome Background", &mut c.chrome_bg);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Chrome Surface", &mut c.chrome_surface);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Chrome Border", &mut c.chrome_border);
                                                        ui.end_row();
                                                        color_row(ctx, ui, editor, "Chrome Text", &mut c.chrome_text);
                                                        ui.end_row();
                                                    });
                                            }).response;

                                            ui.add_space(12.0);

                                            // Fonts & Horizontal Spacing saved inside this Theme
                                            let fonts_resp = ui.vertical(|ui| {
                                                ui.set_width(232.0);
                                                ui.strong("Fonts & Spacing");
                                                ui.add_space(4.0);
                                                ui.label("Normal Tab Font Size:");
                                                ui.add(
                                                    egui::Slider::new(&mut active.font_normal_size, 9.0..=20.0)
                                                        .step_by(0.5)
                                                        .suffix(" px"),
                                                );
                                                ui.add_space(4.0);
                                                ui.label("Small / Ruler / Effect Font:");
                                                ui.add(
                                                    egui::Slider::new(&mut active.font_small_size, 8.0..=16.0)
                                                        .step_by(0.5)
                                                        .suffix(" px"),
                                                );
                                                ui.add_space(4.0);
                                                ui.label("Horizontal Padding:");
                                                ui.add(
                                                    egui::Slider::new(&mut active.horizontal_padding, 0.0..=20.0)
                                                        .step_by(0.5)
                                                        .suffix(" px"),
                                                );
                                                ui.add_space(8.0);
                                                if ui.small_button("Reset Fonts & Padding").clicked() {
                                                    active.font_normal_size = 13.0;
                                                    active.font_small_size = 10.5;
                                                    active.horizontal_padding = 4.5;
                                                }
                                                ui.add_space(12.0);
                                                ui.strong("Grid & Effects Display");
                                                ui.add_space(4.0);
                                                checkbox(
                                                    ui,
                                                    &mut active.show_subdivision_lines,
                                                    "Show beat subdivision vertical lines",
                                                );
                                                checkbox(
                                                    ui,
                                                    &mut active.draw_track_effect_box,
                                                    "Draw a box around track effects",
                                                );
                                            }).response;

                                            let inner_div_x = (colors_resp.rect.right() + fonts_resp.rect.left()) * 0.5;
                                            let c_top = colors_resp.rect.top().min(fonts_resp.rect.top());
                                            let c_bot = colors_resp.rect.bottom().max(fonts_resp.rect.bottom());
                                            let sep_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                                            ui.painter().vline(
                                                inner_div_x,
                                                c_top..=c_bot,
                                                egui::Stroke::new(sep_stroke.width.max(1.0_f32), sep_stroke.color),
                                            );
                                        });
                                    }
                                }
                                OptionsTab::Play => {
                                    #[cfg(not(target_os = "macos"))]
                                    {
                                        let ports = MidiEngine::list_outputs();
                                        let direct_link_live = probe_rsynth_pipe();

                                        ui.strong("MIDI");
                                        ui.separator();
                                        ui.horizontal(|ui| {
                                            ui.label("MIDI Output Device:");
                                            let sel_lbl = if draft.preferred_midi_port.is_empty() {
                                            "(Auto — Default System MIDI)".to_string()
                                            } else {
                                                draft.preferred_midi_port.clone()
                                            };
                                            egui::ComboBox::from_id_salt("opt_midi_port")
                                                .width(210.0)
                                                .selected_text(sel_lbl)
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut draft.preferred_midi_port,
                                                        String::new(),
                                                    "(Auto — Default System MIDI)",
                                                    );
                                                    for p in &ports {
                                                        ui.selectable_value(
                                                            &mut draft.preferred_midi_port,
                                                            p.name.clone(),
                                                            &p.name,
                                                        );
                                                    }
                                                });
                                            if direct_link_live {
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(56, 217, 192),
                                                    format!("{} rSynth detected", icon::CHECK_CIRCLE),
                                                );
                                            }
                                        });
                                        checkbox(ui, &mut draft.enable_bank_selection, "Enable bank selection");
                                        ui.horizontal(|ui| {
                                            if ui.small_button("Connect / Test").clicked() {
                                                match midi.open_port(&draft.preferred_midi_port) {
                                                    Ok(name) => {
                                                        editor.status_notice =
                                                            Some(format!("Connected MIDI: {name}"))
                                                    }
                                                    Err(e) => editor.status_notice = Some(e),
                                                }
                                            }
                                            if ui.small_button("Refresh Devices").clicked() {
                                                editor.status_notice = Some(if probe_rsynth_pipe() {
                                                    "Detected rSynth (Direct Link) pipe.".to_string()
                                                } else {
                                                    "Refreshed MIDI output devices.".to_string()
                                                });
                                            }
                                        });
                                        if !direct_link_live && draft.preferred_midi_port == RSYNTH_PIPE_PORT_NAME {
                                            ui.colored_label(
                                                egui::Color32::from_rgb(245, 158, 11),
                                                "rSynth (Direct Link) selected — launch rSynth to connect.",
                                            );
                                        }
                                    }
                                    #[cfg(target_os = "macos")]
                                    {
                                        let ports = MidiEngine::list_outputs();
                                        let auto_label = format!("Automatic — {BUILTIN_SYNTH_PORT_NAME} (built-in)");

                                        ui.strong("MIDI");
                                        ui.separator();
                                        ui.horizontal(|ui| {
                                            ui.label("MIDI Output Device:");
                                            let sel_lbl = if draft.preferred_midi_port.is_empty() {
                                                auto_label.clone()
                                            } else {
                                                draft.preferred_midi_port.clone()
                                            };
                                            egui::ComboBox::from_id_salt("opt_midi_port")
                                                .width(240.0)
                                                .selected_text(sel_lbl)
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut draft.preferred_midi_port,
                                                        String::new(),
                                                        &auto_label,
                                                    );
                                                    for p in &ports {
                                                        if p.name == BUILTIN_SYNTH_PORT_NAME {
                                                            continue;
                                                        }
                                                        ui.selectable_value(
                                                            &mut draft.preferred_midi_port,
                                                            p.name.clone(),
                                                            &p.name,
                                                        );
                                                    }
                                                });
                                        });
                                        ui.weak("Choose a CoreMIDI destination (IAC Driver, a hardware port or a software instrument) to play through another synth.");
                                        checkbox(ui, &mut draft.enable_bank_selection, "Enable bank selection");
                                        ui.horizontal(|ui| {
                                            if ui.small_button("Connect / Test").clicked() {
                                                match midi.open_port(&draft.preferred_midi_port) {
                                                    Ok(name) => {
                                                        editor.status_notice =
                                                            Some(format!("Connected MIDI: {name}"))
                                                    }
                                                    Err(e) => editor.status_notice = Some(e),
                                                }
                                            }
                                            if ui.small_button("Refresh Devices").clicked() {
                                                editor.status_notice =
                                                    Some("Refreshed MIDI output devices.".to_string());
                                            }
                                        });
                                        if !draft.preferred_midi_port.is_empty()
                                            && !ports.iter().any(|p| p.name == draft.preferred_midi_port)
                                        {
                                            ui.colored_label(
                                                egui::Color32::from_rgb(245, 158, 11),
                                                format!(
                                                    "'{}' is not currently connected.",
                                                    draft.preferred_midi_port
                                                ),
                                            );
                                        }
                                    }

                                    ui.add_space(10.0);
                                    ui.strong("Metronome");
                                    ui.separator();
                                    checkbox(ui, &mut draft.metronome_enabled, "Enable metronome during playback");
                                    egui::Grid::new("opt_metro_grid")
                                        .num_columns(2)
                                        .spacing([14.0, 8.0])
                                        .show(ui, |ui| {
                                            ui.label("Metronome Volume:");
                                            ui.horizontal(|ui| {
                                                ui.add(
                                                    egui::Slider::new(&mut draft.metronome_volume, 0..=127)
                                                        .show_value(false),
                                                );
                                                ui.add(
                                                    egui::DragValue::new(&mut draft.metronome_volume)
                                                        .range(0..=127),
                                                );
                                            });
                                            ui.end_row();

                                            ui.label("");
                                            checkbox(
                                                ui,
                                                &mut draft.accent_first_beat,
                                                "Accent first beat of bar",
                                            );
                                            ui.end_row();

                                            ui.label("Metronome Drum:");
                                            let drum_lbl = GM_DRUM_KEYS
                                                .iter()
                                                .find(|&&(k, _)| k == draft.metronome_drum)
                                                .map_or_else(
                                                    || format!("{} - Drum", draft.metronome_drum),
                                                    |&(k, n)| format!("{k} - {n}"),
                                                );
                                            egui::ComboBox::from_id_salt("opt_metro_drum")
                                                .width(210.0)
                                                .selected_text(drum_lbl)
                                                .show_ui(ui, |ui| {
                                                    for &(k, name) in GM_DRUM_KEYS {
                                                        ui.selectable_value(
                                                            &mut draft.metronome_drum,
                                                            k,
                                                            format!("{k} - {name}"),
                                                        );
                                                    }
                                                });
                                            ui.end_row();
                                        });
                                }
                                OptionsTab::MidiImport => {
                                    ui.add(
                                        egui::Label::new(
                                            "Please keep in mind that importing MIDI is not an exact science: MIDI only defines notes, without the concept of strings and frets. Please experiment - these options may help you achieve better imports.",
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    ui.add_space(10.0);

                                    ui.strong("On import to a new song or track");
                                    ui.separator();
                                    ui.label("Strings & Tuning for imported tracks:");
                                    ui.indent("midi_import_tuning_modes", |ui| {
                                        radio_value(ui, 
                                            &mut draft.midi_import_tuning_mode,
                                            MidiImportTuningMode::Standard,
                                            "Standard Guitar/Bass",
                                        );
                                        radio_value(ui, 
                                            &mut draft.midi_import_tuning_mode,
                                            MidiImportTuningMode::Smart,
                                            "Smart (Guitar for fretted instruments, Free-Form for wide-range/keys)",
                                        );
                                        radio_value(ui, 
                                            &mut draft.midi_import_tuning_mode,
                                            MidiImportTuningMode::AlwaysFreeForm,
                                            "Always Free-Form (7-string range fit)",
                                        );
                                        ui.add_space(4.0);
                                        checkbox(
                                            ui,
                                            &mut draft.midi_import_try_user_tunings,
                                            "Try to use my tunings before Free-Form",
                                        )
                                        .on_hover_text(
                                            "Test saved custom tunings first and use the best zero-drop match if one fits",
                                        );
                                    });
                                    ui.add_space(6.0);
                                    checkbox(
                                        ui,
                                        &mut draft.midi_import_detect_non_ringing,
                                        "Attempt to detect a non-ringing track",
                                    );
                                    ui.horizontal(|ui| {
                                        ui.add_space(22.0);
                                        ui.weak("e.g. for bass tracks - any new note on the track always stops all previous ones");
                                    });

                                    ui.add_space(10.0);
                                    ui.strong("On all imports");
                                    ui.separator();
                                    checkbox(
                                        ui,
                                        &mut draft.midi_import_detect_muted_strings,
                                        "Attempt to detect muted (x) strings",
                                    );
                                    ui.horizontal(|ui| {
                                        ui.add_space(22.0);
                                        ui.weak("May interfere with genuine staccato notes");
                                    });
                                    ui.add_space(4.0);
                                    checkbox(
                                        ui,
                                        &mut draft.midi_import_detect_atrs,
                                        "Attempt to detect alternate time regions (triplets, 32nds, tuplets)",
                                    );
                                    ui.horizontal(|ui| {
                                        ui.add_space(22.0);
                                        ui.weak("Creates triplet/tuplet/32nd timing regions where notes do not align to plain 16ths");
                                    });
                                    ui.add_space(4.0);
                                    checkbox(
                                        ui,
                                        &mut draft.midi_import_place_stops,
                                        "Attempt to match MIDI note duration with stops (*)",
                                    );
                                    ui.horizontal(|ui| {
                                        ui.add_space(22.0);
                                        ui.add_enabled_ui(draft.midi_import_place_stops, |ui| {
                                            checkbox(
                                                ui,
                                                &mut draft.midi_import_skip_close_stops,
                                                "Do not place stops if the next note on that string is within",
                                            );
                                            let gap_enabled = draft.midi_import_place_stops
                                                && draft.midi_import_skip_close_stops;
                                            ui.add_enabled_ui(gap_enabled, |ui| {
                                                egui::ComboBox::from_id_salt("opt_midi_stop_gap")
                                                    .width(44.0)
                                                    .selected_text(format!(
                                                        "{}",
                                                        draft.midi_import_stop_gap_spaces
                                                    ))
                                                    .show_ui(ui, |ui| {
                                                        for v in 1u8..=3u8 {
                                                            ui.selectable_value(
                                                                &mut draft.midi_import_stop_gap_spaces,
                                                                v,
                                                                format!("{v}"),
                                                            );
                                                        }
                                                    });
                                            });
                                            ui.label("spaces");
                                        });
                                    });
                                }
                                OptionsTab::Songs => {
                                    ui.strong("TabIt Compatibility & Community Tabs");
                                    ui.separator();
                                    ui.add(
                                        egui::Label::new(
                                            "Downstroke is fully compatible with TabIt (.tbt) tablature files. You can download tens of thousands of .tbt songs shared by other musicians at:",
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    ui.hyperlink("https://tabarea.net/");
                                    ui.add_space(10.0);

                                    ui.strong("Sample Songs");
                                    ui.separator();
                                    let samples = crate::embedded_songs::EMBEDDED_TBTS;
                                    if samples.is_empty() {
                                        ui.weak(
                                            "No bundled .tbt files were found in assets/tbt at build time.",
                                        );
                                    } else {
                                        egui::Frame::group(ui.style()).show(ui, |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("opt_sample_songs_scroll")
                                                .max_height(260.0)
                                                .show(ui, |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    for (idx, (name, _bytes)) in
                                                        samples.iter().enumerate()
                                                    {
                                                        if ui
                                                            .selectable_label(
                                                                false,
                                                                format!(
                                                                    "{}  {name}",
                                                                    icon::MUSIC_NOTES
                                                                ),
                                                            )
                                                            .clicked()
                                                        {
                                                            dialog_action =
                                                                DialogAction::OpenEmbeddedSong(idx);
                                                            close = true;
                                                        }
                                                    }
                                                });
                                        });
                                    }
                                }
                            }
                        }).response;

                        ui.add_space(12.0);

                        // Right Pane: About Rabit
                        let right_resp = ui.vertical_centered(|ui| {
                            ui.set_width(250.0);
                            #[cfg(not(target_os = "macos"))]
                            let pane_top = ui.cursor().top();
                            ui.add_space(8.0);
                            #[cfg(not(target_os = "macos"))]
                            {
                            if let Some(tex) = logo_tex {
                                let logo_w = 168.0_f32;
                                let aspect = tex.aspect_ratio().max(0.25);
                                let logo_size = egui::Vec2::new(logo_w, logo_w / aspect);
                                let (img_r, img_resp) = ui.allocate_exact_size(
                                    logo_size,
                                    egui::Sense::click(),
                                );
                                ui.painter().image(
                                    tex.id(),
                                    img_r,
                                    egui::Rect::from_min_max(
                                        egui::Pos2::ZERO,
                                        egui::Pos2::new(1.0, 1.0),
                                    ),
                                    egui::Color32::WHITE,
                                );
                                if img_resp.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if img_resp.on_hover_text("https://roph.eu").clicked() {
                                    ctx.open_url(egui::OpenUrl::new_tab("https://roph.eu"));
                                }
                            }
                            ui.add_space(8.0);
                            let title_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(format!(
                                            "Rabit {}",
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .size(18.0)
                                        .strong(),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_text("https://roph.eu");
                            if title_resp.hovered() {
                                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if title_resp.clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab("https://roph.eu"));
                            }

                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.label(
                                    "A native desktop tablature editing suite, both created in homage to and extending in features beyond the beloved ",
                                );
                                ui.hyperlink_to("TabIt", "https://www.tabit.net/");
                                ui.label(".");
                            });

                            let intro_end_y = ui.cursor().top();
                            let target_h = left_resp.rect.height().max(420.0);
                            let footer_h_id = egui::Id::new("rabit_options_about_footer_h");
                            let est_footer_h = ui
                                .ctx()
                                .data(|d| d.get_temp::<f32>(footer_h_id))
                                .unwrap_or(68.0);
                            let target_footer_top = pane_top
                                + (target_h - est_footer_h).max(intro_end_y - pane_top + 16.0);
                            ui.add_space((target_footer_top - intro_end_y).max(16.0));

                            let footer_resp = ui.vertical_centered(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.label("Get new versions, source code and help at ");
                                    ui.hyperlink_to("GitHub", "https://github.com/Roph/Rabit");
                                    ui.label(".");
                                });
                                ui.add_space(8.0);
                                ui.weak(
                                    egui::RichText::new("Written with Gemini, in Rust")
                                        .italics()
                                        .size(11.0),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.label(
                                        egui::RichText::new(".tbt support thanks to ")
                                            .weak()
                                            .italics()
                                            .size(11.0),
                                    );
                                    ui.hyperlink_to(
                                        egui::RichText::new("Brenton Bostick").italics().size(11.0),
                                        "https://github.com/bostick/tabit-file-format",
                                    );
                                    ui.label(
                                        egui::RichText::new("'s research.")
                                            .weak()
                                            .italics()
                                            .size(11.0),
                                    );
                                });
                            });
                            let measured_footer_h = footer_resp.response.rect.height();
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(footer_h_id, measured_footer_h));
                            }
                            #[cfg(target_os = "macos")]
                            {
                                const REPO: &str = "https://github.com/heyitsbarish/Downstroke";
                                if let Some(tex) = logo_tex {
                                    let (img_r, img_resp) = ui.allocate_exact_size(
                                        egui::Vec2::splat(96.0),
                                        egui::Sense::click(),
                                    );
                                    ui.painter().image(
                                        tex.id(),
                                        img_r,
                                        egui::Rect::from_min_max(
                                            egui::Pos2::ZERO,
                                            egui::Pos2::new(1.0, 1.0),
                                        ),
                                        egui::Color32::WHITE,
                                    );
                                    if img_resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(REPO)
                                        .clicked()
                                    {
                                        ctx.open_url(egui::OpenUrl::new_tab(REPO));
                                    }
                                }
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Downstroke {}",
                                        include_str!("../../macos/VERSION").trim()
                                    ))
                                    .size(18.0)
                                    .strong(),
                                );
                                ui.add_space(8.0);
                                ui.label(
                                    "A native macOS tablature editor and MIDI player with built-in General MIDI playback.",
                                );
                                ui.add_space(12.0);
                                ui.label("Downstroke by Barish Rocco Madanoglu");
                                ui.hyperlink_to("github.com/heyitsbarish/Downstroke", REPO);
                                ui.add_space(16.0);
                                // Wrapped rows keep the links inline with their sentence.
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.label("Based on ");
                                    ui.hyperlink_to(
                                        concat!("Rabit ", env!("CARGO_PKG_VERSION")),
                                        "https://github.com/Roph/Rabit",
                                    );
                                    ui.label(", the original app by ");
                                    ui.hyperlink_to("Roph", "https://github.com/Roph");
                                    ui.label(".");
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.label("Built for ");
                                    ui.hyperlink_to("TabIt", "https://www.tabit.net");
                                    ui.label(" (.tbt) compatibility.");
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.label(".tbt support thanks to ");
                                    ui.hyperlink_to(
                                        "Brenton Bostick",
                                        "https://github.com/bostick/tabit-file-format",
                                    );
                                    ui.label("'s research.");
                                });
                            }
                        }).response;

                        let main_div_x = (left_resp.rect.right() + right_resp.rect.left()) * 0.5;
                        let p_top = left_resp.rect.top().min(right_resp.rect.top());
                        let p_bot = left_resp.rect.bottom().max(right_resp.rect.bottom());
                        let sep_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                        ui.painter().vline(
                            main_div_x,
                            p_top..=p_bot,
                            egui::Stroke::new(sep_stroke.width.max(1.0_f32), sep_stroke.color),
                        );
                    });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            commit_options_draft(ctx, draft, options, midi);
                            close = true;
                        }
                        if ui.button("Apply").clicked() {
                            commit_options_draft(ctx, draft, options, midi);
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::NewSong {
            spaces_per_bar,
            num_bars,
            tempo,
        } => {
            egui::Window::new("New Song").collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Spaces per bar:");
                    ui.add(egui::DragValue::new(spaces_per_bar).range(4..=64));
                });
                ui.horizontal(|ui| {
                    ui.label("Number of bars:");
                    ui.add(egui::DragValue::new(num_bars).range(1..=256));
                });
                ui.horizontal(|ui| {
                    ui.label("Initial tempo (BPM):");
                    ui.add(egui::DragValue::new(tempo).range(30..=500));
                });
                ui.horizontal(|ui| {
                    if ui.button("Create").clicked() {
                        dialog_action = DialogAction::CreateNewSong {
                            spaces_per_bar: *spaces_per_bar,
                            num_bars: *num_bars,
                            tempo: *tempo,
                        };
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::MoveTracks => {
            egui::Window::new("Move / Manage Tracks").collapsible(false).default_width(360.0).show(ctx, |ui| {
                let count = editor.song.tracks.len();
                let mut action_move: Option<(usize, isize)> = None;
                let mut action_del: Option<usize> = None;
                let ch_map = editor.song.compute_midi_channel_map();
                for i in 0..count {
                    let tr = &editor.song.tracks[i];
                    let is_ch10 = ch_map.get(i).copied() == Some(9);
                    let emoji = track_instrument_emoji(tr, is_ch10);
                    let name = track_instrument_name(tr, is_ch10);
                    ui.horizontal(|ui| {
                        ui.label(format!("Track {}: {emoji} {name}", i + 1));
                        if ui.add_enabled(i > 0, egui::Button::new("Up")).clicked() {
                            action_move = Some((i, -1));
                        }
                        if ui.add_enabled(i + 1 < count, egui::Button::new("Down")).clicked() {
                            action_move = Some((i, 1));
                        }
                        if ui.add_enabled(count > 1, egui::Button::new("Delete")).clicked() {
                            action_del = Some(i);
                        }
                    });
                }
                if let Some((idx, dir)) = action_move {
                    editor.move_track(idx, dir);
                }
                if let Some(idx) = action_del {
                    editor.delete_track(idx);
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        }
        ActiveDialog::AddBars {
            num_bars,
            spaces_per_bar,
            at_end,
        } => {
            egui::Window::new("Add Bars").collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Bars to insert:");
                    ui.add(egui::DragValue::new(num_bars).range(1..=128));
                });
                ui.horizontal(|ui| {
                    ui.label("Spaces per bar:");
                    ui.add(egui::DragValue::new(spaces_per_bar).range(4..=64));
                });
                radio_value(ui, at_end, true, "Append at end of song");
                radio_value(ui, at_end, false, "Insert before current bar");
                ui.horizontal(|ui| {
                    if ui.button("Insert").clicked() {
                        editor.add_bars(*num_bars, *spaces_per_bar, *at_end);
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::RecreateBarLines { spaces_per_bar } => {
            egui::Window::new("Recreate Bar Lines").collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Spaces per bar:");
                    ui.add(egui::DragValue::new(spaces_per_bar).range(4..=64));
                });
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        editor.recreate_bar_lines(*spaces_per_bar);
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::GoToBar { bar } => {
            let max_bar = editor.song.sorted_bar_starts().len().max(1);
            egui::Window::new("Go to Bar").collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("Bar (1..={max_bar}):"));
                    ui.add(egui::DragValue::new(bar).range(1..=max_bar));
                });
                ui.horizontal(|ui| {
                    if ui.button("Go").clicked() {
                        let bars = editor.song.sorted_bar_starts();
                        if let Some(&plain) = bars.get(bar.saturating_sub(1)) {
                            if let Some(tr) = editor.current_track() {
                                let sp = tr.plain_to_track_space(plain);
                                editor.set_cursor(editor.cursor.track_idx, sp, editor.cursor.visual_string);
                                scroll.scroll_to_cursor = true;
                            }
                        }
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::RepeatClose { count } => {
            egui::Window::new("Repeat Close").collapsible(false).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Repeat Times (jumps back, 1..=99):");
                    ui.add(egui::DragValue::new(count).range(1..=99));
                });
                ui.weak("1 = jump back once (plays section twice).");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Set Close Repeat").clicked() {
                        editor.set_close_repeat(Some(*count));
                        close = true;
                    }
                    if ui.button("Remove Close Repeat").clicked() {
                        editor.set_close_repeat(None);
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::Atr {
            mode,
            custom_num,
            custom_den,
        } => {
            egui::Window::new("Create Alternate-Time Region")
                .collapsible(false)
                .resizable(false)
                .default_width(350.0)
                .show(ctx, |ui| {
                    if let Some(sel) = editor.selection {
                        let sel_count = sel.end_space.saturating_sub(sel.start_space) + 1;
                        radio_value(ui, mode, AtrMode::Half32nd, "32nd note (2:1)");
                        radio_value(ui, mode, AtrMode::Triplet, "Triplet (3:2)");
                        ui.horizontal(|ui| {
                            radio_value(ui, mode, AtrMode::Custom, "Custom ratio:");
                            let custom_en = *mode == AtrMode::Custom;
                            ui.add_enabled(custom_en, egui::Label::new("Fit"));
                            ui.add_enabled(
                                custom_en,
                                egui::DragValue::new(custom_num).range(1..=16),
                            );
                            ui.add_enabled(custom_en, egui::Label::new("spaces into every"));
                            ui.add_enabled(
                                custom_en,
                                egui::DragValue::new(custom_den).range(1..=16),
                            );
                        });
                        ui.add_space(6.0);
                        let space_word = if sel_count == 1 { "space is" } else { "spaces are" };
                        ui.weak(format!("{sel_count} {space_word} selected."));
                        ui.add_space(8.0);
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("OK").clicked() {
                                let (num, den) = match *mode {
                                    AtrMode::Half32nd => (2u8, 1u8),
                                    AtrMode::Triplet => (3u8, 2u8),
                                    AtrMode::Custom => (*custom_num, *custom_den),
                                };
                                match editor.apply_atr(den, num) {
                                    Ok(()) => close = true,
                                    Err(err) => next_error = Some(err),
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    } else {
                        ui.label(
                            "You must select at least 1 space before creating an alternate-time region.",
                        );
                        ui.add_space(8.0);
                        ui.vertical_centered(|ui| {
                            if ui.button("   OK   ").clicked() {
                                close = true;
                            }
                        });
                    }
                });
        }
        ActiveDialog::Error(msg) => {
            let msg_text = msg.clone();
            egui::Window::new("Downstroke")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(360.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(icon::WARNING)
                                .size(24.0)
                                .color(egui::Color32::from_rgb(239, 68, 68)),
                        );
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(msg_text).wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if ui.button("   OK   ").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ChordScaleHelper {
            tab,
            root_fret,
            chord_idx,
            scale_idx,
            start_visual_str,
            step_spaces,
        } => {
            egui::Window::new("Chord & Scale Insertion Helper")
                .collapsible(false)
                .default_width(380.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(tab, HelperTab::Chord, "Insert Chord");
                        ui.selectable_value(tab, HelperTab::Scale, "Insert Scale");
                    });
                    ui.separator();
                    let max_fret = editor.current_track().map_or(24, |t| t.highest_note);
                    let str_count = editor.current_track().map_or(6, |t| t.string_count as usize);
                    ui.horizontal(|ui| {
                        ui.label("Root Fret:");
                        ui.add(egui::DragValue::new(root_fret).range(0..=max_fret));
                    });

                    match tab {
                        HelperTab::Chord => {
                            ui.horizontal(|ui| {
                                ui.label("Lowest Visual String (1=Top .. Bottom):");
                                ui.add(egui::DragValue::new(start_visual_str).range(0..=str_count.saturating_sub(1)));
                            });
                            let lbl = CHORD_TEMPLATES.get(*chord_idx).map_or("Major", |c| c.name);
                            egui::ComboBox::from_label("Chord Voicing")
                                .selected_text(lbl)
                                .show_ui(ui, |ui| {
                                    for (i, c) in CHORD_TEMPLATES.iter().enumerate() {
                                        ui.selectable_value(chord_idx, i, c.name);
                                    }
                                });
                            ui.add_space(6.0);
                            if ui.button("Insert Chord at Cursor").clicked() {
                                if editor.insert_chord(*root_fret, *chord_idx, *start_visual_str) {
                                    midi.preview_space(
                                        &editor.song,
                                        editor.cursor.track_idx,
                                        editor.cursor.space_idx,
                                        editor.play_while_editing,
                                        options,
                                    );
                                }
                                close = true;
                            }
                        }
                        HelperTab::Scale => {
                            ui.horizontal(|ui| {
                                ui.label("Spacing (spaces per note):");
                                ui.add(egui::DragValue::new(step_spaces).range(1..=8));
                            });
                            let lbl = SCALE_TEMPLATES.get(*scale_idx).map_or("Major", |s| s.name);
                            egui::ComboBox::from_label("Scale Pattern")
                                .selected_text(lbl)
                                .show_ui(ui, |ui| {
                                    for (i, s) in SCALE_TEMPLATES.iter().enumerate() {
                                        ui.selectable_value(scale_idx, i, s.name);
                                    }
                                });
                            ui.add_space(6.0);
                            if ui.button("Insert Scale From Cursor").clicked() {
                                editor.insert_scale(*root_fret, *scale_idx, *step_spaces);
                                close = true;
                            }
                        }
                    }

                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
        }
        ActiveDialog::ExportMidi {
            all_tracks,
            include_muted,
            include_bank_selects,
            include_repeats,
            default_file_name,
        } => {
            egui::Window::new("Export Standard MIDI (.mid)").collapsible(false).show(ctx, |ui| {
                radio_value(ui, all_tracks, true, "All Tracks");
                radio_value(ui, all_tracks, false, "Current Track Only");
                checkbox(ui, include_muted, "Include muted string ('x') events");
                checkbox(ui, include_bank_selects, "Include Bank Select (CC0)");
                checkbox(ui, include_repeats, "Include repeats");
                ui.horizontal(|ui| {
                    if ui.button("Save MIDI...").clicked() {
                        let indices: Vec<usize> = if *all_tracks {
                            (0..editor.song.tracks.len()).collect()
                        } else {
                            vec![editor.cursor.track_idx]
                        };
                        let bytes = export_midi_bytes(
                            &editor.song,
                            &indices,
                            *include_muted,
                            *include_bank_selects,
                            *include_repeats,
                        );
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("MIDI File", &["mid", "midi"])
                            .set_file_name(default_file_name.as_str())
                            .save_file()
                        {
                            match std::fs::write(&path, bytes) {
                                Ok(_) => editor.status_notice = Some(format!("Exported MIDI: {}", path.display())),
                                Err(e) => editor.status_notice = Some(format!("MIDI export failed: {e}")),
                            }
                        }
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        }
        ActiveDialog::ExportText {
            all_tracks,
            line_width,
            break_at_bar,
            preview,
        } => {
            egui::Window::new("Export ASCII Tablature (.txt)")
                .collapsible(false)
                .resizable(true)
                .default_width(560.0)
                .show(ctx, |ui| {
                    let mut regen = false;
                    ui.horizontal(|ui| {
                        regen |= radio_value(ui, all_tracks, true, "All Tracks").changed();
                        regen |= radio_value(ui, all_tracks, false, "Current Track").changed();
                        regen |= checkbox(ui, break_at_bar, "Break at Bar Lines").changed();
                        ui.label("Width:");
                        regen |= ui.add(egui::DragValue::new(line_width).range(40..=140)).changed();
                    });
                    if regen {
                        let indices: Vec<usize> = if *all_tracks {
                            (0..editor.song.tracks.len()).collect()
                        } else {
                            vec![editor.cursor.track_idx]
                        };
                        *preview = export_ascii_text(&editor.song, *line_width, *break_at_bar, &indices);
                    }
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(preview)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Copy to Clipboard").clicked() {
                            ctx.copy_text(preview.clone());
                            editor.status_notice = Some("Copied ASCII tablature to clipboard.".to_string());
                        }
                        if ui.button("Save .txt...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Text File", &["txt"])
                                .set_file_name("tablature.txt")
                                .save_file()
                            {
                                let _ = std::fs::write(&path, preview.as_bytes());
                                editor.status_notice = Some(format!("Saved {}", path.display()));
                            }
                            close = true;
                        }
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::TimeAtCursor => {
            egui::Window::new("Time at Cursor").collapsible(false).show(ctx, |ui| {
                let exact_plain = editor
                    .current_track()
                    .map_or(0.0, |t| t.track_space_to_plain_exact(editor.cursor.space_idx));
                let plain_int = (exact_plain + 1e-6).floor() as usize;
                let bar = editor.song.bar_number_for_plain(plain_int);
                let ignore_rep = editor.ignore_repeats_on_playback;
                let cur_ms = editor.song.time_at_cursor_ms(exact_plain, ignore_rep);
                let dur_ms = editor.song.song_duration_ms(ignore_rep);
                let ms_rep = editor.song.time_at_cursor_ms(exact_plain, false);
                let dur_rep = editor.song.song_duration_ms(false);
                let ms_norep = editor.song.time_at_cursor_ms(exact_plain, true);
                let dur_norep = editor.song.song_duration_ms(true);
                ui.label(format!(
                    "Track: {}  |  Bar: {}  |  Space: {}",
                    editor.cursor.track_idx + 1,
                    bar,
                    editor.cursor.space_idx + 1
                ));
                ui.label(format!(
                    "Repeats mode: {}",
                    if ignore_rep { "Ignoring repeats" } else { "Playing repeats" }
                ));
                ui.separator();
                ui.strong(format!("Time at cursor: {}", fmt_ms(cur_ms)));
                ui.strong(format!("Song duration: {}", fmt_ms(dur_ms)));
                ui.add_space(4.0);
                ui.weak(format!(
                    "With repeats: {} / {}  |  Ignoring repeats: {} / {}",
                    fmt_ms(ms_rep),
                    fmt_ms(dur_rep),
                    fmt_ms(ms_norep),
                    fmt_ms(dur_norep)
                ));
                ui.add_space(6.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        }
        ActiveDialog::HelpShortcuts => {
            egui::Window::new("Downstroke Keyboard & Tablature Guide")
                .collapsible(false)
                .resizable(true)
                .default_width(620.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("help_shortcuts_scroll")
                        .max_height(430.0)
                        .show(ui, |ui| {
                            #[cfg(target_os = "macos")]
                            {
                                shortcut_section(
                                    ui,
                                    "help_nav_edit",
                                    "Navigation & Note Entry",
                                    &[
                                        ("0 - 9", "Enter fret or MIDI drum key (two digits combine up to Track Highest Note)"),
                                        ("x / *", "Enter Muted String ('x') or Stop Ring ('*')"),
                                        ("Spacebar", "Clear fret, text, effects, or cleanly aligned ATR slice"),
                                        ("⌫", "Clear fret or string effect at cursor"),
                                        ("Arrows", "Move cursor by space or across strings & text rows"),
                                        ("Page Up / Page Down", "Move cursor one bar left / right (hold ⇧ to select)"),
                                        ("⌥Page Up / ⌥Page Down", "Jump to previous / next Staff Break (hold ⇧ to select)"),
                                        ("⌃Page Up / ⌃Page Down", "Switch to previous / next track (hold ⇧ to expand selection)"),
                                        ("Home / End", "Jump to start / end of the track"),
                                        ("⌃Home / ⌃End", "Jump to first space / last note (hold ⇧ to select)"),
                                        ("⌘G", "Go to Bar"),
                                    ],
                                );
                                ui.weak("On a laptop: fn↑ / fn↓ are Page Up / Page Down, and fn← / fn→ are Home / End.");
                                ui.add_space(10.0);

                                shortcut_section(
                                    ui,
                                    "help_selection",
                                    "Selection & Structural Edits",
                                    &[
                                        ("Drag / ⇧ + move", "Create or extend selection range (⇧Page Down extends it to all tracks)"),
                                        ("⌘C / ⌘X / ⌘V", "Copy / Cut / Paste selected spaces and track effects"),
                                        ("⌘Z / ⇧⌘Z", "Undo / Redo"),
                                        ("⌘← / ⌘→", "Shift notes left / right on active track (add ⇧ for all tracks)"),
                                        ("⌥← / ⌥→", "Shift bar lines left / right across the song"),
                                        ("⌥⌘← / ⌥⌘→", "Shift notes and bar lines together on all tracks"),
                                        ("⌘↑ / ⌘↓", "Move note to adjacent string (keeps the pitch)"),
                                        ("⌘D / ⇧⌘D", "Duplicate current bar / Copy bar into next bar"),
                                        ("⌘A / ⌃L", "Track Properties / Song Info & Sections"),
                                    ],
                                );
                                ui.add_space(10.0);

                                shortcut_section(
                                    ui,
                                    "help_fx",
                                    "String & Track Effects",
                                    &[
                                        ("(", "Soft Note (85% velocity)"),
                                        ("h / p", "Hammer On / Pull Off"),
                                        ("b / ^ / r", "Bend / Bend Up / Release Bend"),
                                        ("/ / \\", "Slide Up / Slide Down"),
                                        ("~ / < / {", "Vibrato / Harmonic / Tremolo"),
                                        ("s / t / w", "Slap / Tap / Whammy Bar Bend"),
                                        ("F / ⇧F", "Open Track Effects, then press T I V P B R M C L E to jump to a setting"),
                                        ("⌃T / ⌃I / ⌃H / ⌃Q", "Open Tempo / Instrument / Volume / Controller Change"),
                                        ("⌃D / ⌃U", "Toggle Stroke Down / Stroke Up at cursor"),
                                        ("⌘⌫", "Clear Track Effects at cursor or across selection"),
                                        ("Right-Click Selection", "Open Fade/Slide Effect... automation or selective Clear... submenu"),
                                    ],
                                );
                                ui.add_space(10.0);

                                shortcut_section(
                                    ui,
                                    "help_play",
                                    "Bars, Playback & Files",
                                    &[
                                        ("| (Pipe)", "Toggle Bar Line"),
                                        ("⌘B or ⌃K", "Toggle Staff Break (Double Bar)"),
                                        ("[ or ⌃E  and  ] or ⌃R", "Toggle Open Repeat / Set Close Repeat count (1-99)"),
                                        ("⌃W", "Create Alternate-Time Region from the selection"),
                                        ("⌘I", "Time at Cursor"),
                                        ("⇧⌘T or ⌃M", "Song Tempo & Tap Tempo"),
                                        ("↩ / ⌘↩ / ⌘.", "Play Current Track / Play All Tracks / Stop (or F5 / F6 / F8)"),
                                        ("⌘K or F11", "Toggle Metronome"),
                                        ("F9", "Toggle Return to Start on Stop"),
                                        ("⌘+ / ⌘- / ⌘0", "Zoom In / Zoom Out / Reset Zoom to 100% (or ⌘-scroll or pinch)"),
                                        ("⇧ + scroll", "Scroll tracks vertically when horizontal wheel mode is active"),
                                        ("⌘N / ⌘O / ⌘S / ⌘,", "New / Open / Save / Settings"),
                                        ("⌘W / ⌃⇥", "Close Tab / Next Tab"),
                                    ],
                                );
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                            let m = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
                            let s_all_del = format!("{m}+Shift+Del / {m}+Shift+Ins");
                            let s_bar = format!("{m}+Left / {m}+Right");
                            let s_sb = format!("{m}+Alt+Left / {m}+Alt+Right");
                            let s_home = format!("{m}+Home / {m}+End");
                            let s_copy = format!("{m}+C / {m}+X / {m}+V");
                            let s_up = format!("{m}+Up / {m}+Down");
                            let s_track = format!("{m}+A / {m}+G / {m}+L / {m}+M");
                            let s_undo = if cfg!(target_os = "macos") {
                                "Cmd+Z / Cmd+Y (Cmd+Shift+Z)"
                            } else {
                                "Ctrl+Z / Ctrl+Y"
                            };
                            let s_clr_fx = format!("{m}+Backspace");
                            let s_spec_fx = format!("{m}+T / {m}+I / {m}+H / {m}+Q");
                            let s_stroke = format!("{m}+D / {m}+U");
                            let s_bars = format!("| (Pipe) / {m}+K");
                            let s_rep = format!("[ / {m}+E  and  ] / {m}+R");
                            let s_atr = format!("{m}+W / {m}+#");
                            let s_zoom = format!("{m}++ / {m}+- / {m}+0");
                            let s_file = format!("{m}+N / {m}+O / {m}+S / {m}+,");

                            shortcut_section(
                                ui,
                                "help_nav_edit",
                                "Navigation & Note Entry",
                                &[
                                    ("0 - 9", "Enter fret or MIDI drum key (two digits combine up to Track Highest Note)"),
                                    ("x / *", "Enter Muted String ('x') or Stop Ring ('*')"),
                                    ("Spacebar", "Clear fret, text, effects, or cleanly aligned ATR slice"),
                                    ("Backspace", "Clear fret or string effect at cursor"),
                                    ("Arrows", "Move cursor by space or across strings & text rows"),
                                    (s_bar.as_str(), "Move cursor one bar left / right (hold Shift to select)"),
                                    (s_sb.as_str(), "Jump to previous / next Staff Break (hold Shift to select)"),
                                    ("PgUp / PgDn", "Switch to previous / next track (hold Shift to expand selection)"),
                                    (s_home.as_str(), "Jump to first space / last note on active track"),
                                ],
                            );
                            ui.add_space(10.0);

                            shortcut_section(
                                ui,
                                "help_selection",
                                "Selection & Structural Edits",
                                &[
                                    ("Drag / Shift+Move", "Create or extend selection range (Shift+PgUp/PgDn selects all tracks)"),
                                    (s_copy.as_str(), "Copy / Cut / Paste selected spaces and track effects"),
                                    ("Ins / Del", "Shift notes right / left on active track (+Ctrl for All Tracks)"),
                                    ("Shift+Ins / Shift+Del", "Shift bar lines right / left across the song"),
                                    (s_all_del.as_str(), "Shift notes AND bar lines right / left on All Tracks"),
                                    (s_up.as_str(), "Move note vertically to adjacent string (pitch-preserving)"),
                                    (s_track.as_str(), "Track Properties / Go to Bar / Title & Info / Song Tempo"),
                                    (s_undo, "Undo / Redo"),
                                ],
                            );
                            ui.add_space(10.0);

                            shortcut_section(
                                ui,
                                "help_fx",
                                "String & Track Effects",
                                &[
                                    ("(", "Soft Note (85% velocity)"),
                                    ("h / p", "Hammer On / Pull Off"),
                                    ("b / ^ / r", "Bend / Bend Up / Release Bend"),
                                    ("/ / \\", "Slide Up / Slide Down"),
                                    ("~ / < / {", "Vibrato / Harmonic / Tremolo"),
                                    ("s / t / w", "Slap / Tap / Whammy Bar Bend"),
                                    ("F / Shift+F", "Open Track Effects (press P/B/R/M/C/V/T/I to jump to field)"),
                                    (s_spec_fx.as_str(), "Open Tempo / Instrument / Volume / Controller Change"),
                                    (s_stroke.as_str(), "Toggle Stroke Down / Stroke Up at cursor"),
                                    (s_clr_fx.as_str(), "Clear Track Effects at cursor or across selection"),
                                    ("Right-Click Selection", "Open Fade/Slide Effect... automation or selective Clear... submenu"),
                                ],
                            );
                            ui.add_space(10.0);

                            shortcut_section(
                                ui,
                                "help_play",
                                "Bars, Playback & Files",
                                &[
                                    (s_bars.as_str(), "Toggle Bar Line / Toggle Staff Break (Double Bar)"),
                                    (s_rep.as_str(), "Toggle Open Repeat / Set Close Repeat count (1-99)"),
                                    (s_atr.as_str(), "Create Alternate-Time Region / Time at Cursor"),
                                    ("F5 / F6 / F8", "Play Current Track / Play All Tracks / Stop Playback"),
                                    ("F9 / F11", "Toggle Rewind After Stop / Toggle Metronome"),
                                    ("Shift+Wheel", "Scroll tracks vertically when horizontal wheel mode is active"),
                                    (s_zoom.as_str(), "Zoom In / Zoom Out / Reset Zoom to 100% (or +Wheel)"),
                                    (s_file.as_str(), "New / Open / Save / Options"),
                                ],
                            );
                            }
                        });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ConfirmSaveAll { count } => {
            egui::Window::new("Save All Open Tabs")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Save all {count} open tabs? Any untitled tabs will prompt for a file location."
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save All").clicked() {
                            dialog_action = DialogAction::ConfirmSaveAll;
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ConfirmCloseTab { tab_idx, doc_name } => {
            let idx = *tab_idx;
            egui::Window::new("Unsaved Tab Changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Save changes to \"{doc_name}\" before closing this tab?"
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            dialog_action = DialogAction::CloseTabSaveAndClose(idx);
                            close = true;
                        }
                        if ui.button("Don't Save").clicked() {
                            dialog_action = DialogAction::CloseTabDiscardAndClose(idx);
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ConfirmExit {
            doc_name,
            dirty_count,
        } => {
            egui::Window::new("Unsaved Changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if *dirty_count > 1 {
                        ui.label(format!(
                            "{dirty_count} open tabs have unsaved changes. Save \"{doc_name}\" first?"
                        ));
                    } else {
                        ui.label(format!(
                            "Save changes to \"{doc_name}\" before quitting Downstroke?"
                        ));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let save_lbl = if *dirty_count > 1 {
                            "Save & Next"
                        } else {
                            "Save"
                        };
                        if ui.button(save_lbl).clicked() {
                            dialog_action = DialogAction::SaveAndExit;
                            close = true;
                        }
                        let exit_lbl = if *dirty_count > 1 {
                            "Discard All & Exit"
                        } else {
                            "Exit Anyway"
                        };
                        if ui.button(exit_lbl).clicked() {
                            dialog_action = DialogAction::DiscardAndExit;
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        #[cfg(not(target_os = "macos"))]
        ActiveDialog::RsynthNotDetected {
            current_track_only,
            start_plain,
            preserve_start_pos,
        } => {
            egui::Window::new("rSynth Not Detected")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(420.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(icon::WARNING)
                                .size(24.0)
                                .color(egui::Color32::from_rgb(245, 158, 11)),
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(
                                    "rSynth (Direct Link) is selected as your MIDI output, but rSynth was not detected on this system.",
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.add_space(4.0);
                            ui.weak("Start rSynth to stream via Direct Link, or switch Rabit back to the default MIDI output device.");
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Switch to Default Output & Play").clicked() {
                            dialog_action = DialogAction::SwitchFromRsynthToDefault {
                                play_after: true,
                                current_track_only: *current_track_only,
                                start_plain: *start_plain,
                                preserve_start_pos: *preserve_start_pos,
                            };
                            close = true;
                        }
                        if ui.button("Switch to Default Output").clicked() {
                            dialog_action = DialogAction::SwitchFromRsynthToDefault {
                                play_after: false,
                                current_track_only: *current_track_only,
                                start_plain: *start_plain,
                                preserve_start_pos: *preserve_start_pos,
                            };
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        #[cfg(target_os = "macos")]
        ActiveDialog::MidiOutputUnavailable {
            port_name,
            current_track_only,
            start_plain,
            preserve_start_pos,
        } => {
            egui::Window::new("MIDI Output Unavailable")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(420.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(icon::WARNING)
                                .size(24.0)
                                .color(egui::Color32::from_rgb(245, 158, 11)),
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(format!(
                                    "'{port_name}' is selected as your MIDI output, but it is not currently connected."
                                ))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.add_space(4.0);
                            ui.weak(format!(
                                "Reconnect the device, or switch Downstroke back to {BUILTIN_SYNTH_PORT_NAME}."
                            ));
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Switch to Default Output & Play").clicked() {
                            dialog_action = DialogAction::SwitchFromRsynthToDefault {
                                play_after: true,
                                current_track_only: *current_track_only,
                                start_plain: *start_plain,
                                preserve_start_pos: *preserve_start_pos,
                            };
                            close = true;
                        }
                        if ui.button("Switch to Default Output").clicked() {
                            dialog_action = DialogAction::SwitchFromRsynthToDefault {
                                play_after: false,
                                current_track_only: *current_track_only,
                                start_plain: *start_plain,
                                preserve_start_pos: *preserve_start_pos,
                            };
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::PasteMismatchConfirm => {
            egui::Window::new("Track Tuning / String Mismatch")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(430.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            "You're attempting to paste to a track that has different strings or tuning - What would you like to do?",
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Attempt to map notes to new track").clicked() {
                            let res = editor.paste_mapped();
                            if res.out_of_bounds_count > 0 || res.discarded_count > 0 {
                                next_dialog = Some(ActiveDialog::ConversionWarning {
                                    title: "Paste Conversion Notice".to_string(),
                                    out_of_bounds_count: res.out_of_bounds_count,
                                    discarded_count: res.discarded_count,
                                    details: res.details,
                                });
                            } else {
                                close = true;
                            }
                        }
                        if ui.button("Raw paste (TabIt behavior)").clicked() {
                            editor.paste_raw();
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ConversionWarning {
            title,
            out_of_bounds_count,
            discarded_count,
            details,
        } => {
            let win_title = title.clone();
            egui::Window::new(win_title)
                .collapsible(false)
                .resizable(true)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(460.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_top(|ui| {
                        let has_warn = *discarded_count > 0 || *out_of_bounds_count > 0;
                        ui.label(
                            egui::RichText::new(if has_warn { icon::WARNING } else { icon::INFO })
                                .size(24.0)
                                .color(if has_warn {
                                    egui::Color32::from_rgb(245, 158, 11)
                                } else {
                                    egui::Color32::from_rgb(96, 165, 250)
                                }),
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            if *discarded_count > 0 && *out_of_bounds_count > 0 {
                                ui.strong(format!(
                                    "{discarded_count} note(s) had to be discarded and {out_of_bounds_count} note(s) required ignoring fret boundaries."
                                ));
                            } else if *discarded_count > 0 {
                                ui.strong(format!(
                                    "{discarded_count} note(s) could not fit on the available strings/tuning and were discarded."
                                ));
                            } else if *out_of_bounds_count > 0 {
                                ui.strong(format!(
                                    "{out_of_bounds_count} note(s) exceeded track fret boundaries and were placed above the normal fret limit."
                                ));
                            } else if !details.is_empty() {
                                ui.strong("Import completed with notes:");
                            }
                            if !details.is_empty() {
                                ui.add_space(6.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("conv_warn_details")
                                    .max_height(180.0)
                                    .show(ui, |ui| {
                                        for line in details {
                                            ui.add(
                                                egui::Label::new(format!("• {line}"))
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                            );
                                        }
                                    });
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if ui.button("   OK   ").clicked() {
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ImportMidi(state) => {
            let now = Instant::now();
            if let Some((_, _, until)) = state.conflict_flash {
                if now >= until {
                    state.conflict_flash = None;
                } else {
                    ctx.request_repaint();
                }
            }

            let song_track_count = editor.song.tracks.len();
            let ch_map = editor.song.compute_midi_channel_map();
            let track_labels: Vec<(bool, &'static str, &'static str)> = editor
                .song
                .tracks
                .iter()
                .enumerate()
                .map(|(ti, tr)| {
                    let is_ch10 = ch_map.get(ti).copied() == Some(9);
                    (
                        tr.is_drum,
                        track_instrument_emoji(tr, is_ch10),
                        track_instrument_name(tr, is_ch10),
                    )
                })
                .collect();

            let mut open_new_track_for: Option<usize> = None;

            egui::Window::new(format!("Import MIDI to Current Song — {}", state.file_name))
                .id(egui::Id::new("import_midi_to_song_win"))
                .collapsible(false)
                .resizable(true)
                .default_width(740.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Choose which MIDI tracks to import and where each track should go.");
                    });
                    ui.separator();

                    // Dual-pane aligned headers
                    ui.columns(2, |cols| {
                        cols[0].strong("Source MIDI Tracks");
                        cols[1].strong("Destination in Current Song");
                    });
                    ui.separator();

                    egui::ScrollArea::vertical()
                        .id_salt("import_midi_rows_scroll")
                        .max_height(320.0)
                        .show(ui, |ui| {
                            let row_count = state.rows.len();
                            for row_idx in 0..row_count {
                                let info = state.rows[row_idx].info.clone();
                                let gm_em = if info.is_drum {
                                    gm_drum_kit_emoji(info.program)
                                } else {
                                    gm_instrument_emoji(info.program)
                                };
                                let gm_name = if info.is_drum {
                                    gm_drum_kit_name(info.program).unwrap_or("Drum Kit")
                                } else {
                                    GM_INSTRUMENTS
                                        .get(info.program as usize)
                                        .copied()
                                        .unwrap_or("Instrument")
                                };

                                // Existing owners map: which active row owns each existing track index
                                let existing_owners: Vec<Option<usize>> = (0..track_labels.len())
                                    .map(|ti| {
                                        state.rows.iter().enumerate().find_map(|(oi, r)| {
                                            if oi != row_idx
                                                && r.checked
                                                && r.dest == ImportRowDest::Existing(ti)
                                            {
                                                Some(oi)
                                            } else {
                                                None
                                            }
                                        })
                                    })
                                    .collect();

                                let other_new_count = state
                                    .rows
                                    .iter()
                                    .enumerate()
                                    .filter(|&(oi, r)| {
                                        oi != row_idx
                                            && r.checked
                                            && r.dest == ImportRowDest::NewTrack
                                    })
                                    .count();
                                let can_add_new =
                                    song_track_count + other_new_count < MAX_RABIT_TRACKS;

                                let flash_until = state
                                    .conflict_flash
                                    .and_then(|(ri, _, until)| {
                                        (ri == row_idx && now < until).then_some(until)
                                    });

                                let existing_drum_indices: Vec<usize> = track_labels
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(ti, &(is_d, _, _))| is_d.then_some(ti))
                                    .collect();

                                ui.columns(2, |cols| {
                                    // Left pane: MIDI track info + checkbox
                                    cols[0].horizontal(|ui| {
                                        if ui
                                            .checkbox(&mut state.rows[row_idx].checked, "")
                                            .changed()
                                        {
                                            if state.rows[row_idx].checked {
                                                if info.is_drum
                                                    && state.rows[row_idx].dest
                                                        == ImportRowDest::Nothing
                                                {
                                                    if let Some(&sole_ti) = existing_drum_indices
                                                        .iter()
                                                        .find(|&&ti| {
                                                            existing_owners
                                                                .get(ti)
                                                                .copied()
                                                                .flatten()
                                                                .is_none()
                                                        })
                                                    {
                                                        state.rows[row_idx].dest =
                                                            ImportRowDest::Existing(sole_ti);
                                                    } else if existing_drum_indices.is_empty()
                                                        && can_add_new
                                                    {
                                                        if state.rows[row_idx].new_track.is_none() {
                                                            let mut tr = Track::new(
                                                                InstrumentKind::Drums6,
                                                                16,
                                                                0,
                                                            );
                                                            tr.string_count = 7;
                                                            tr.tuning = options.default_tuning_for(
                                                                InstrumentKind::Drums6,
                                                            );
                                                            tr.clean_program = info.program;
                                                            tr.muted_program = info.program;
                                                            tr.midi_channel_cfg = 9;
                                                            tr.highest_note = 99;
                                                            tr.display_midi_notes = true;
                                                            state.rows[row_idx].new_track =
                                                                Some(tr);
                                                        }
                                                        state.rows[row_idx].dest =
                                                            ImportRowDest::NewTrack;
                                                    }
                                                }
                                            } else if matches!(
                                                state.rows[row_idx].dest,
                                                ImportRowDest::Existing(_)
                                            ) || (info.is_drum
                                                && state.rows[row_idx].dest
                                                    == ImportRowDest::NewTrack)
                                            {
                                                state.rows[row_idx].dest = ImportRowDest::Nothing;
                                            }
                                        }
                                        ui.vertical(|ui| {
                                            ui.strong(format!(
                                                "{}. {}",
                                                row_idx + 1,
                                                info.name
                                            ));
                                            let drum_tag = if info.is_drum {
                                                " [Drums / Ch 10]"
                                            } else {
                                                ""
                                            };
                                            ui.weak(format!(
                                                "{gm_em} {gm_name} · {} note(s){drum_tag}",
                                                info.note_count
                                            ));
                                        });
                                    });

                                    // Right pane: Destination dropdown + Edit New Track + FX checkbox
                                    cols[1].vertical(|ui| {
                                        if flash_until.is_some() {
                                            ui.colored_label(
                                                egui::Color32::from_rgb(245, 158, 11),
                                                "Already assigned",
                                            );
                                        }

                                        ui.horizontal(|ui| {
                                            let cur_dest = state.rows[row_idx].dest;
                                            let selected_text = match cur_dest {
                                                ImportRowDest::Nothing => "(Nothing)".to_string(),
                                                ImportRowDest::Existing(ti) => {
                                                    if let Some((_, em, nm)) = track_labels.get(ti)
                                                    {
                                                        format!("Track {}: {em} {nm}", ti + 1)
                                                    } else {
                                                        format!("Track {}", ti + 1)
                                                    }
                                                }
                                                ImportRowDest::NewTrack => {
                                                    if let Some(nt) =
                                                        &state.rows[row_idx].new_track
                                                    {
                                                        format!(
                                                            "New Track ({})",
                                                            nt.instrument_kind.label()
                                                        )
                                                    } else {
                                                        "New Track...".to_string()
                                                    }
                                                }
                                            };

                                            let frame_stroke = if let Some(until) = flash_until {
                                                let blink = ((until
                                                    .saturating_duration_since(now)
                                                    .as_millis()
                                                    / 160)
                                                    % 2)
                                                    == 0;
                                                let col = if blink {
                                                    egui::Color32::from_rgb(239, 68, 68)
                                                } else {
                                                    egui::Color32::from_rgb(245, 158, 11)
                                                };
                                                egui::Stroke::new(1.5_f32, col)
                                            } else {
                                                egui::Stroke::NONE
                                            };

                                            let drum_dest_locked = info.is_drum
                                                && state.rows[row_idx].checked
                                                && ((existing_drum_indices.len() == 1
                                                    && matches!(
                                                        cur_dest,
                                                        ImportRowDest::Existing(_)
                                                    ))
                                                    || (existing_drum_indices.is_empty()
                                                        && cur_dest == ImportRowDest::NewTrack));

                                            ui.add_enabled_ui(!drum_dest_locked, |ui| {
                                                egui::Frame::NONE
                                                    .stroke(frame_stroke)
                                                    .corner_radius(egui::CornerRadius::same(4))
                                                    .show(ui, |ui| {
                                                        egui::ComboBox::from_id_salt((
                                                            "import_midi_dest",
                                                            row_idx,
                                                        ))
                                                        .width(210.0)
                                                        .selected_text(selected_text)
                                                        .show_ui(ui, |ui| {
                                                            if ui
                                                                .selectable_label(
                                                                    cur_dest == ImportRowDest::Nothing,
                                                                    "(Nothing)",
                                                                )
                                                                .clicked()
                                                            {
                                                                state.rows[row_idx].dest =
                                                                    ImportRowDest::Nothing;
                                                            }

                                                            ui.separator();
                                                            for (ti, &(tr_is_drum, em, ref nm)) in
                                                                track_labels.iter().enumerate()
                                                            {
                                                                let drum_ok =
                                                                    info.is_drum == tr_is_drum;
                                                                let owner = existing_owners
                                                                    .get(ti)
                                                                    .copied()
                                                                    .flatten();
                                                                let mut lbl = format!(
                                                                    "Track {}: {em} {nm}",
                                                                    ti + 1
                                                                );
                                                                if let Some(oi) = owner {
                                                                    lbl.push_str(&format!(
                                                                        " [Assigned to #{}]",
                                                                        oi + 1
                                                                    ));
                                                                }
                                                                let is_sel = cur_dest
                                                                    == ImportRowDest::Existing(ti);
                                                                let resp = ui
                                                                    .add_enabled_ui(drum_ok, |ui| {
                                                                        ui.selectable_label(is_sel, lbl)
                                                                    })
                                                                    .inner
                                                                    .on_disabled_hover_text(
                                                                        if info.is_drum {
                                                                            "MIDI drum tracks can only map to Drum tracks"
                                                                        } else {
                                                                            "Non-drum MIDI tracks cannot map to Drum tracks"
                                                                        },
                                                                    );
                                                                if resp.clicked() {
                                                                    if let Some(holder) = owner {
                                                                        state.conflict_flash = Some((
                                                                            holder,
                                                                            ti,
                                                                            Instant::now()
                                                                                + Duration::from_secs(2),
                                                                        ));
                                                                    } else {
                                                                        state.rows[row_idx].dest =
                                                                            ImportRowDest::Existing(ti);
                                                                        state.rows[row_idx].checked =
                                                                            true;
                                                                    }
                                                                }
                                                            }

                                                            ui.separator();
                                                            let new_btn = ui
                                                                .add_enabled_ui(
                                                                    can_add_new
                                                                        || cur_dest
                                                                            == ImportRowDest::NewTrack,
                                                                    |ui| {
                                                                        ui.selectable_label(
                                                                            cur_dest
                                                                                == ImportRowDest::NewTrack,
                                                                            "New Track...",
                                                                        )
                                                                    },
                                                                )
                                                                .inner
                                                                .on_disabled_hover_text(
                                                                    "Maximum of 16 tracks reached",
                                                                );
                                                            if new_btn.clicked() {
                                                                open_new_track_for = Some(row_idx);
                                                            }
                                                        });
                                                    });
                                            })
                                            .response
                                            .on_disabled_hover_text(
                                                "Locked to drum track destination (uncheck to clear)",
                                            );

                                            if state.rows[row_idx].dest == ImportRowDest::NewTrack {
                                                if ui
                                                    .small_button("Edit...")
                                                    .on_hover_text(
                                                        "Configure instrument & tuning for this new track",
                                                    )
                                                    .clicked()
                                                {
                                                    open_new_track_for = Some(row_idx);
                                                }
                                            }

                                            checkbox(ui, &mut state.rows[row_idx].import_fx, "FX")
                                                .on_hover_text(
                                                    "Import MIDI tempo, instrument, controller, and pitch-bend effects",
                                                );
                                        });
                                    });
                                });
                                ui.add_space(4.0);
                            }
                        });

                    if let Some(ri) = open_new_track_for {
                        let row = &state.rows[ri];
                        let draft = row.new_track.clone().unwrap_or_else(|| {
                            if let Ok(smf) = Smf::parse(&state.raw_bytes) {
                                configure_auto_new_track(
                                    &smf,
                                    &row.info,
                                    &MidiImportSettings::from_options(options),
                                )
                            } else {
                            let kind = if row.info.is_drum {
                                InstrumentKind::Drums6
                            } else {
                                row.info.suggested_kind
                            };
                            let mut tr = Track::new(kind, 16, 0);
                            if tr.is_drum {
                                tr.string_count = 7;
                            }
                            tr.tuning = options.default_tuning_for(kind);
                            tr.clean_program = row.info.program;
                            tr.muted_program = row.info.program;
                            tr.midi_channel_cfg = if row.info.is_drum { 9 } else { -1 };
                            tr.highest_note = if row.info.is_drum { 99 } else { 24 };
                            tr.display_midi_notes = row.info.is_drum;
                            tr
                            }
                        });
                        let preset = match_tuning_preset_name(options, &draft);
                        state.editing_new_track = Some(NewTrackEditorState {
                            row_idx: ri,
                            lock_drum_mode: row.info.is_drum,
                            tab: TrackPropTab::Main,
                            draft,
                            selected_preset: preset,
                            selected_controller: ControllerChoice::PitchBend,
                            save_as_open: false,
                            save_as_name: String::new(),
                        });
                    }

                    ui.separator();

                    // Bottom spanning pane: Placement + Track Budget + Import / Cancel
                    ui.strong("Existing Track Placement");
                    ui.horizontal(|ui| {
                        radio_value(ui, 
                            &mut state.existing_placement,
                            MidiExistingPlacement::ReplaceFromStart,
                            "Replace existing track(s) from start",
                        );
                        radio_value(ui, 
                            &mut state.existing_placement,
                            MidiExistingPlacement::InsertAtCursor,
                            "Insert at current cursor position",
                        );
                    });

                    let new_count = state
                        .rows
                        .iter()
                        .filter(|r| r.checked && r.dest == ImportRowDest::NewTrack)
                        .count();
                    let active_count = state
                        .rows
                        .iter()
                        .filter(|r| r.checked && !matches!(r.dest, ImportRowDest::Nothing))
                        .count();
                    let checked_missing_dest = state
                        .rows
                        .iter()
                        .any(|r| r.checked && r.dest == ImportRowDest::Nothing);
                    let total_after = song_track_count + new_count;

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.weak(format!(
                            "Tracks after import: {total_after} / {MAX_RABIT_TRACKS}  |  Selected streams: {active_count}"
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                            let can_import = active_count > 0
                                && !checked_missing_dest
                                && total_after <= MAX_RABIT_TRACKS;
                            let import_tip = if active_count == 0 {
                                "Assign at least one MIDI track to an existing or new track"
                            } else if checked_missing_dest {
                                "Choose a destination (or uncheck) for every checked MIDI track"
                            } else if total_after > MAX_RABIT_TRACKS {
                                "Maximum of 16 tracks exceeded"
                            } else {
                                "Import selected MIDI tracks into the current song"
                            };
                            if ui
                                .add_enabled(can_import, egui::Button::new("Import"))
                                .on_disabled_hover_text(import_tip)
                                .clicked()
                            {
                                match Smf::parse(&state.raw_bytes) {
                                    Ok(smf) => {
                                        let mut new_tracks = Vec::new();
                                        let mut mappings = Vec::new();
                                        for row in &state.rows {
                                            if !row.checked {
                                                continue;
                                            }
                                            let dest = match row.dest {
                                                ImportRowDest::Nothing => continue,
                                                ImportRowDest::Existing(ti) => {
                                                    MidiImportDest::ExistingTrack(ti)
                                                }
                                                ImportRowDest::NewTrack => {
                                                    let nt_idx = new_tracks.len();
                                                    let tr = row.new_track.clone().unwrap_or_else(
                                                        || {
                                                            configure_auto_new_track(
                                                                &smf,
                                                                &row.info,
                                                                &MidiImportSettings::from_options(
                                                                    options,
                                                                ),
                                                            )
                                                        },
                                                    );
                                                    new_tracks.push(tr);
                                                    MidiImportDest::NewTrack(nt_idx)
                                                }
                                            };
                                            mappings.push(MidiImportMapping {
                                                info: row.info.clone(),
                                                dest,
                                                import_fx: row.import_fx,
                                            });
                                        }

                                        let import_settings =
                                            MidiImportSettings::from_options(options);
                                        match editor.apply_midi_import_to_current_song(
                                            &smf,
                                            &mappings,
                                            &new_tracks,
                                            state.existing_placement,
                                            &import_settings,
                                        ) {
                                            Ok(summary) => {
                                                scroll.scroll_to_cursor = true;
                                                if summary.out_of_bounds_count > 0
                                                    || summary.discarded_count > 0
                                                    || !summary.details.is_empty()
                                                {
                                                    next_dialog = Some(
                                                        ActiveDialog::ConversionWarning {
                                                            title: "MIDI Import Notice".to_string(),
                                                            out_of_bounds_count: summary
                                                                .out_of_bounds_count,
                                                            discarded_count: summary
                                                                .discarded_count,
                                                            details: summary.details,
                                                        },
                                                    );
                                                } else {
                                                    close = true;
                                                }
                                            }
                                            Err(e) => {
                                                next_error = Some(e);
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        next_error =
                                            Some(format!("Failed to parse MIDI file: {e}"));
                                    }
                                }
                            }
                        });
                    });
                });

            // Nested "New Track..." Configuration Window
            let ImportMidiState {
                rows,
                editing_new_track,
                ..
            } = state;
            if let Some(nt) = editing_new_track.as_mut() {
                let row_name = rows
                    .get(nt.row_idx)
                    .map_or_else(|| "MIDI Track".to_string(), |r| r.info.name.clone());
                let mut finish_sub: Option<bool> = None;
                egui::Window::new(format!("Configure New Track — {row_name}"))
                    .id(egui::Id::new("import_midi_new_track_win"))
                    .collapsible(false)
                    .resizable(true)
                    .default_width(470.0)
                    .show(ctx, |ui| {
                        render_track_properties_tabs(
                            ui,
                            "nt",
                            song_track_count,
                            true,
                            Some(nt.lock_drum_mode),
                            &mut nt.tab,
                            &mut nt.draft,
                            &mut nt.selected_preset,
                            &mut nt.selected_controller,
                            &mut nt.save_as_open,
                            &mut nt.save_as_name,
                            None,
                            None,
                            editor,
                            options,
                        );
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("OK").clicked() {
                                finish_sub = Some(true);
                            }
                            if ui.button("Cancel").clicked() {
                                finish_sub = Some(false);
                            }
                        });
                    });
                if let Some(accept) = finish_sub {
                    let ri = nt.row_idx;
                    if accept {
                        let configured = nt.draft.clone();
                        if let Some(row) = rows.get_mut(ri) {
                            row.new_track = Some(configured);
                            row.dest = ImportRowDest::NewTrack;
                            row.checked = true;
                        }
                    } else if let Some(row) = rows.get_mut(ri) {
                        if row.new_track.is_none() && row.dest == ImportRowDest::NewTrack {
                            row.dest = ImportRowDest::Nothing;
                        }
                    }
                    *editing_new_track = None;
                }
            }
        }
        ActiveDialog::ExtendedFormatNotice {
            dont_show_again,
            summary,
        } => {
            egui::Window::new(ext_label!(" Format"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(440.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(icon::INFO)
                                .size(24.0)
                                .color(egui::Color32::from_rgb(56, 189, 248)),
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(summary.as_str())
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    "This song goes beyond original TabIt's capabilities. It still saves as a compatible .tbt file that opens in TabIt, but extra metadata, sections, colors, titles, and CC7/CC11 effects only display or play in Downstroke, Rabit and other apps that support them.",
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.add_space(4.0);
                            ui.weak("Removing all extended data automatically reverts the file to a classic .tbt.");
                        });
                    });
                    ui.add_space(10.0);
                    ui.checkbox(dont_show_again, "Don't show this message again");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("   OK   ").clicked() {
                            if *dont_show_again {
                                options.seen_extended_format_notice = true;
                                options.save();
                            }
                            close = true;
                        }
                    });
                });
        }
        ActiveDialog::ExtIntegrityWarning { warning_lines } => {
            egui::Window::new("Extended Data Layout Changed")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(460.0)
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(icon::WARNING)
                                .size(24.0)
                                .color(egui::Color32::from_rgb(245, 158, 11)),
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(
                                    "This .tbt file appears to have been edited outside this app (for example, in original TabIt). Its bar layout no longer matches the stored integrity check, so timeline-anchored extended markers (sections, CC7/CC11, title/color changes) may be shifted.",
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            if !warning_lines.is_empty() {
                                ui.add_space(6.0);
                                for line in warning_lines.iter().take(6) {
                                    ui.weak(format!("• {line}"));
                                }
                            }
                        });
                    });
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        if ui.button("Keep (shifted) & review").clicked() {
                            editor.status_notice = Some(
                                "Kept extended data as loaded. Review markers or re-anchor in Title & Comments.".to_string(),
                            );
                            close = true;
                        }
                        if ui.button("Re-anchor to current layout").clicked() {
                            editor.song.ext_integrity_status = IntegrityStatus::Match;
                            editor.song.ext_warnings.clear();
                            editor.dirty = true;
                            editor.status_notice = Some(
                                "Re-anchored extended data to current layout. Save to update the integrity check.".to_string(),
                            );
                            close = true;
                        }
                        if ui
                            .button("Strip timeline extended data (keep metadata)")
                            .clicked()
                        {
                            editor.push_undo();
                            editor.song.strip_timeline_ext_data();
                            editor.song.ext_integrity_status = IntegrityStatus::None;
                            editor.song.ext_warnings.clear();
                            editor.status_notice = Some(
                                "Stripped timeline extended events while preserving song metadata.".to_string(),
                            );
                            close = true;
                        }
                    });
                });
        }
    }

    if let Some(err) = next_error {
        *dlg = ActiveDialog::Error(err);
    } else if let Some(nd) = next_dialog {
        *dlg = nd;
    } else if open_help_shortcuts {
        *dlg = ActiveDialog::HelpShortcuts;
    } else if close {
        *dlg = ActiveDialog::None;
    }
    dialog_action
}

pub fn match_tuning_preset_name(options: &AppOptions, tr: &Track) -> String {
    let n = (tr.string_count as usize).clamp(1, 8);
    tuning_presets_for(tr.instrument_kind)
        .iter()
        .find(|p| p.offsets[..n] == tr.tuning[..n])
        .map(|p| p.name.to_string())
        .or_else(|| {
            options
                .user_tunings
                .iter()
                .find(|u| {
                    u.instrument_kind == tr.instrument_kind && u.offsets[..n] == tr.tuning[..n]
                })
                .map(|u| u.name.clone())
        })
        .unwrap_or_else(|| "(Custom)".to_string())
}

#[allow(clippy::too_many_arguments)]
fn render_track_properties_tabs(
    ui: &mut egui::Ui,
    id_prefix: &str,
    ti: usize,
    is_new_track: bool,
    drum_filter: Option<bool>,
    tab: &mut TrackPropTab,
    draft: &mut Track,
    selected_preset: &mut String,
    selected_controller: &mut ControllerChoice,
    save_as_open: &mut bool,
    save_as_name: &mut String,
    mut note_update_mode: Option<&mut TuningNoteUpdateMode>,
    mut tuning_error: Option<&mut Option<String>>,
    editor: &mut EditorState,
    options: &mut AppOptions,
) {
    ui.horizontal(|ui| {
        ui.selectable_value(tab, TrackPropTab::Main, "Main");
        ui.selectable_value(tab, TrackPropTab::Tuning, "Tuning");
        ui.selectable_value(tab, TrackPropTab::Playback, "Playback");
    });
    ui.separator();

    match tab {
        TrackPropTab::Main => {
            ui.add_space(4.0);
            ui.strong("Instrument");
            ui.separator();
            ui.columns(2, |cols| {
                let pairs = [
                    [
                        InstrumentKind::Bass4,
                        InstrumentKind::Bass5,
                        InstrumentKind::Banjo5,
                    ],
                    [
                        InstrumentKind::Guitar6,
                        InstrumentKind::Drums6,
                        InstrumentKind::Guitar7,
                    ],
                ];
                for (col_idx, group) in pairs.iter().enumerate() {
                    for &k in group {
                        let allowed = drum_filter.is_none_or(|want| k.is_drum() == want);
                        let resp = cols[col_idx]
                            .add_enabled(
                                allowed,
                                egui::RadioButton::new(draft.instrument_kind == k, k.label()),
                            )
                            .on_disabled_hover_text(if drum_filter == Some(true) {
                                "MIDI drum tracks can only map to a Drum track"
                            } else {
                                "Non-drum MIDI tracks cannot map to a Drum track"
                            });
                        if resp.clicked() && draft.instrument_kind != k {
                            let was_drum = draft.is_drum;
                            draft.instrument_kind = k;
                            draft.string_count = k.string_count();
                            draft.is_drum = k.is_drum();
                            draft.tuning = options.default_tuning_for(k);
                            *selected_preset = match_tuning_preset_name(options, draft);
                            if let Some(err) = tuning_error.as_deref_mut() {
                                *err = None;
                            }
                            if is_new_track || was_drum != draft.is_drum {
                                let def_prog = k.default_program();
                                draft.clean_program = def_prog;
                                draft.muted_program = def_prog;
                                draft.midi_channel_cfg = if draft.is_drum { 9 } else { -1 };
                                draft.highest_note = if draft.is_drum { 99 } else { 24 };
                                draft.display_midi_notes = draft.is_drum;
                            }
                        }
                    }
                }
            });

            ui.add_space(8.0);
            ui.strong("Text Lines");
            ui.separator();
            checkbox(ui, &mut draft.show_top_line_text, "Text Line on Top");
            checkbox(ui, &mut draft.show_bottom_line_text, "Text Line on Bottom");

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("Highest number that may be entered:");
                if ui
                    .add(egui::DragValue::new(&mut draft.highest_note).range(1..=99))
                    .changed()
                {
                    if let Some(err) = tuning_error.as_deref_mut() {
                        *err = None;
                    }
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(ext_label!(""));
                ui.weak("(optional; ignored by original TabIt)");
            });
            ui.add_space(4.0);
            egui::Grid::new((id_prefix, "ext_main_grid"))
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Custom Title:");
                    let mut title_buf = draft.ext_title.clone().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut title_buf)
                                .desired_width(210.0)
                                .hint_text("Defaults to instrument name"),
                        )
                        .changed()
                    {
                        draft.ext_title = if title_buf.trim().is_empty() {
                            None
                        } else {
                            Some(title_buf)
                        };
                    }
                    ui.end_row();

                    ui.label("Subtitle:");
                    let mut sub_buf = draft.ext_subtitle.clone().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut sub_buf)
                                .desired_width(210.0)
                                .hint_text("e.g., Rhythm, Lead, Clean"),
                        )
                        .changed()
                    {
                        draft.ext_subtitle = if sub_buf.trim().is_empty() {
                            None
                        } else {
                            Some(sub_buf)
                        };
                    }
                    ui.end_row();

                    ui.label("Track Color:");
                    ui.horizontal(|ui| {
                        let mut rgb = draft
                            .ext_color
                            .as_deref()
                            .and_then(parse_hex_rgb)
                            .unwrap_or([99, 102, 241]);
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            draft.ext_color =
                                Some(format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]));
                        }
                        let mut hex_buf = draft.ext_color.clone().unwrap_or_default();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut hex_buf)
                                    .desired_width(82.0)
                                    .hint_text("#RRGGBB"),
                            )
                            .changed()
                        {
                            draft.ext_color = if hex_buf.trim().is_empty() {
                                None
                            } else {
                                Some(normalize_hex_color(&hex_buf).unwrap_or(hex_buf))
                            };
                        }
                        if draft.ext_color.is_some() && ui.small_button("Clear").clicked() {
                            draft.ext_color = None;
                        }
                    });
                    ui.end_row();

                    ui.label("Capo:");
                    ui.horizontal(|ui| {
                        let mut capo_val = draft.capo.unwrap_or(0);
                        if ui
                            .add(egui::DragValue::new(&mut capo_val).range(0..=24))
                            .changed()
                        {
                            draft.capo = if capo_val == 0 {
                                None
                            } else {
                                Some(capo_val)
                            };
                        }
                        ui.weak("(visual only; does not shift playback)");
                    });
                    ui.end_row();
                });
            ui.add_space(4.0);
        }
        TrackPropTab::Tuning => {
            let builtin_presets = tuning_presets_for(draft.instrument_kind);
            let matching_user: Vec<UserTuningPreset> = options
                .user_tunings
                .iter()
                .filter(|u| u.instrument_kind == draft.instrument_kind)
                .cloned()
                .collect();

            ui.columns(2, |cols| {
                cols[0].strong("Tuning");
                cols[0].separator();
                let left_body_top = cols[0].cursor().top();

                cols[1].strong("Presets");
                cols[1].separator();
                egui::Frame::group(cols[1].style()).show(&mut cols[1], |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt((id_prefix, "tuning_presets_scroll"))
                        .max_height(148.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            for p in builtin_presets {
                                let sel = *selected_preset == p.name;
                                if ui.selectable_label(sel, p.name).clicked() {
                                    *selected_preset = p.name.to_string();
                                    draft.tuning = p.offsets;
                                    if let Some(err) = tuning_error.as_deref_mut() {
                                        *err = None;
                                    }
                                }
                            }
                            for up in &matching_user {
                                let sel = *selected_preset == up.name;
                                let lbl = if up.is_default {
                                    format!("{} [Default]", up.name)
                                } else {
                                    up.name.clone()
                                };
                                if ui.selectable_label(sel, lbl).clicked() {
                                    *selected_preset = up.name.clone();
                                    draft.tuning = up.offsets;
                                    if let Some(err) = tuning_error.as_deref_mut() {
                                        *err = None;
                                    }
                                }
                            }
                        });
                });

                cols[1].add_space(4.0);
                let is_user_selected = matching_user.iter().any(|u| u.name == *selected_preset);
                cols[1].horizontal_wrapped(|ui| {
                    if ui.button("Save As...").clicked() {
                        *save_as_open = !*save_as_open;
                        if save_as_name.is_empty() {
                            *save_as_name = if is_user_selected {
                                selected_preset.clone()
                            } else {
                                "Custom Tuning".to_string()
                            };
                        }
                    }
                    if ui
                        .add_enabled(is_user_selected, egui::Button::new("Delete"))
                        .clicked()
                    {
                        options.delete_user_tuning(draft.instrument_kind, selected_preset);
                        *selected_preset = match_tuning_preset_name(options, draft);
                    }
                    if ui.button("Set Default").clicked() {
                        let target_name = if selected_preset.trim().is_empty() {
                            "(Custom Default)".to_string()
                        } else {
                            selected_preset.clone()
                        };
                        options.save_user_tuning(UserTuningPreset {
                            name: target_name.clone(),
                            instrument_kind: draft.instrument_kind,
                            offsets: draft.tuning,
                            is_default: true,
                        });
                        *selected_preset = target_name;
                        editor.status_notice = Some(format!(
                            "Saved default {} tuning preset to tuning folder.",
                            draft.instrument_kind.label()
                        ));
                    }
                    if ui.button("Reset...").clicked() {
                        draft.tuning = draft.instrument_kind.default_tuning();
                        *selected_preset = match_tuning_preset_name(options, draft);
                        if let Some(err) = tuning_error.as_deref_mut() {
                            *err = None;
                        }
                    }
                });

                if *save_as_open {
                    cols[1].add_space(4.0);
                    cols[1].horizontal(|ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(save_as_name);
                        if ui.button("Save").clicked() {
                            let trimmed = save_as_name.trim();
                            let name = if trimmed.is_empty() {
                                format!("Custom {}", matching_user.len() + 1)
                            } else {
                                trimmed.to_string()
                            };
                            options.save_user_tuning(UserTuningPreset {
                                name: name.clone(),
                                instrument_kind: draft.instrument_kind,
                                offsets: draft.tuning,
                                is_default: false,
                            });
                            *selected_preset = name;
                            *save_as_open = false;
                        }
                    });
                }

                // Render strings centered both horizontally and vertically inside the Tuning column
                let right_body_h = (cols[1].min_rect().bottom() - left_body_top).max(0.0);
                let n = (draft.string_count as usize).clamp(1, 8);
                let btn_w = 24.0_f32;
                let mid_w = 76.0_f32;
                let row_h = 22.0_f32;
                let h_gap = 4.0_f32;
                let v_gap = 4.0_f32;
                let row_w = btn_w * 2.0 + mid_w + h_gap * 2.0;
                let strings_h = (n as f32) * row_h + ((n.saturating_sub(1)) as f32) * v_gap;
                let pad_y = ((right_body_h - strings_h) * 0.5).max(4.0);
                let pad_x = ((cols[0].available_width() - row_w) * 0.5).max(0.0);

                cols[0].add_space(pad_y);
                cols[0].scope(|ui| {
                    ui.spacing_mut().item_spacing.y = v_gap;
                    for vs in 0..n {
                        let ls = EditorState::visual_to_logical(draft, vs as isize);
                        let (base_lbl, oct_off) = draft.tuning_display_pair(ls);
                        let disp = if draft.display_midi_notes || oct_off == 0 {
                            format!("{base_lbl:<5}")
                        } else if oct_off > 0 {
                            format!("{base_lbl:<2} +{oct_off}")
                        } else {
                            format!("{base_lbl:<2} {oct_off}")
                        };
                        let base = OPEN_STRING_TO_MIDI_NOTE.get(ls).copied().unwrap_or(0);
                        let min_off = (-base).max(-128) as i8;
                        let max_off = (127 - base).min(127) as i8;

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(pad_x);
                            ui.spacing_mut().item_spacing.x = h_gap;
                            if ui
                                .add_enabled(
                                    draft.tuning[ls] > min_off,
                                    egui::Button::new(icon::CARET_LEFT)
                                        .min_size(egui::Vec2::new(btn_w, row_h)),
                                )
                                .on_hover_text("Tune down 1 semitone")
                                .clicked()
                            {
                                draft.tuning[ls] = draft.tuning[ls].saturating_sub(1).clamp(min_off, max_off);
                                *selected_preset = match_tuning_preset_name(options, draft);
                                if let Some(err) = tuning_error.as_deref_mut() {
                                    *err = None;
                                }
                            }
                            ui.add_sized(
                                [mid_w, row_h],
                                egui::Button::new(egui::RichText::new(disp).monospace().strong())
                                    .frame(true),
                            );
                            if ui
                                .add_enabled(
                                    draft.tuning[ls] < max_off,
                                    egui::Button::new(icon::CARET_RIGHT)
                                        .min_size(egui::Vec2::new(btn_w, row_h)),
                                )
                                .on_hover_text("Tune up 1 semitone")
                                .clicked()
                            {
                                draft.tuning[ls] = draft.tuning[ls].saturating_add(1).clamp(min_off, max_off);
                                *selected_preset = match_tuning_preset_name(options, draft);
                                if let Some(err) = tuning_error.as_deref_mut() {
                                    *err = None;
                                }
                            }
                        });
                    }
                });
                cols[0].add_space(pad_y);
            });

            ui.add_space(6.0);
            ui.strong("Options");
            ui.separator();
            checkbox(
                ui,
                &mut draft.display_midi_notes,
                "Display MIDI key numbers instead of note names",
            );
            ui.horizontal(|ui| {
                ui.label("When playing, transpose");
                let mut abs_val = draft.transpose_half_steps.unsigned_abs().min(24);
                let mut up = draft.transpose_half_steps > 0;
                let changed_val = ui
                    .add(egui::DragValue::new(&mut abs_val).range(0..=24))
                    .changed();
                ui.label("half-steps");
                let dir_lbl = if up { "up" } else { "down" };
                let mut changed_dir = false;
                egui::ComboBox::from_id_salt((id_prefix, "transpose_dir"))
                    .selected_text(dir_lbl)
                    .width(68.0)
                    .show_ui(ui, |ui| {
                        changed_dir |= ui.selectable_value(&mut up, false, "down").changed();
                        changed_dir |= ui.selectable_value(&mut up, true, "up").changed();
                    });
                if changed_val || changed_dir {
                    let s = abs_val as i8;
                    draft.transpose_half_steps = if up { s } else { -s };
                    if let Some(err) = tuning_error.as_deref_mut() {
                        *err = None;
                    }
                }
            });

            let has_existing_notes = !is_new_track
                && editor.song.tracks.get(ti).is_some_and(|orig| {
                    let sc = (orig.string_count as usize).clamp(1, 8);
                    orig.spaces
                        .iter()
                        .any(|sp| sp.notes[..sc].iter().any(|&n| n >= 0x80))
                });
            if has_existing_notes {
                if let Some(mode) = note_update_mode.as_deref_mut() {
                    ui.add_space(6.0);
                    ui.strong("Track already contains notes! Should we:");
                    ui.indent((id_prefix, "tuning_note_update_mode"), |ui| {
                        let mut changed = false;
                        changed |= ui
                            .radio_value(
                                mode,
                                TuningNoteUpdateMode::Keep,
                                "Just change the tuning",
                            )
                            .changed();
                        changed |= ui
                            .radio_value(
                                mode,
                                TuningNoteUpdateMode::ShiftFrets,
                                "Transpose notes to new tuning",
                            )
                            .changed();
                        changed |= ui
                            .radio_value(
                                mode,
                                TuningNoteUpdateMode::MapToTuning,
                                "Map notes to new tuning",
                            )
                            .changed();
                        if changed {
                            if let Some(err) = tuning_error.as_deref_mut() {
                                *err = None;
                            }
                        }
                    });
                }
            }
        }
        TrackPropTab::Playback => {
            let auto_ch = {
                let mut temp_song = editor.song.clone();
                let mut temp_tr = draft.clone();
                temp_tr.midi_channel_cfg = -1;
                if is_new_track {
                    temp_song.tracks.push(temp_tr);
                    let map = temp_song.compute_midi_channel_map();
                    map.last().copied().unwrap_or(0) + 1
                } else if ti < temp_song.tracks.len() {
                    temp_song.tracks[ti] = temp_tr;
                    let map = temp_song.compute_midi_channel_map();
                    map.get(ti).copied().unwrap_or(0) + 1
                } else {
                    1
                }
            };
            let auto_label = format!("Automatically assign - {auto_ch}");

            let effective_ch = if draft.midi_channel_cfg >= 0 {
                draft.midi_channel_cfg as u8
            } else {
                auto_ch.saturating_sub(1)
            };
            let is_ch10 = effective_ch == 9;

            egui::Grid::new((id_prefix, "pb"))
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Instrument");
                    let clean_emoji = if is_ch10 {
                        gm_drum_kit_emoji(draft.clean_program)
                    } else {
                        gm_instrument_emoji(draft.clean_program)
                    };
                    let clean_name = if is_ch10 {
                        gm_drum_kit_name(draft.clean_program).unwrap_or("Custom Drum Kit")
                    } else {
                        GM_INSTRUMENTS
                            .get(draft.clean_program as usize)
                            .copied()
                            .unwrap_or("Program")
                    };
                    egui::ComboBox::from_id_salt((id_prefix, "clean_prog"))
                        .width(290.0)
                        .selected_text(format!("{clean_emoji} {}: {clean_name}", draft.clean_program))
                        .show_ui(ui, |ui| {
                            if is_ch10 {
                                for &(idx, name) in GM_DRUM_KITS {
                                    let em = gm_drum_kit_emoji(idx);
                                    if ui
                                        .selectable_value(
                                            &mut draft.clean_program,
                                            idx,
                                            format!("{em} {idx}: {name}"),
                                        )
                                        .changed()
                                    {
                                        draft.muted_program = draft.clean_program;
                                    }
                                }
                            } else {
                                for (idx, name) in GM_INSTRUMENTS.iter().enumerate() {
                                    let em = gm_instrument_emoji(idx as u8);
                                    if ui
                                        .selectable_value(
                                            &mut draft.clean_program,
                                            idx as u8,
                                            format!("{em} {idx}: {name}"),
                                        )
                                        .changed()
                                    {
                                        draft.muted_program = draft.clean_program;
                                    }
                                }
                            }
                        });
                    ui.end_row();

                    ui.label("Bank");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut draft.midi_bank).range(0..=127));
                        if draft.midi_bank == 0 {
                            ui.weak("(Default)");
                        }
                    });
                    ui.end_row();

                    ui.label("");
                    let mut let_notes_ring = !draft.dont_let_ring;
                    if checkbox(ui, &mut let_notes_ring, "Let Notes Ring").changed() {
                        draft.dont_let_ring = !let_notes_ring;
                    }
                    ui.end_row();

                    ui.label("Volume");
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut draft.volume, 0..=127).show_value(false));
                        ui.add(egui::DragValue::new(&mut draft.volume).range(0..=127));
                    });
                    ui.end_row();

                    ui.label("Controllers");
                    ui.vertical(|ui| {
                        egui::ComboBox::from_id_salt((id_prefix, "ctrl_sel"))
                            .width(180.0)
                            .selected_text(selected_controller.label())
                            .show_ui(ui, |ui| {
                                for c in [
                                    ControllerChoice::PitchBend,
                                    ControllerChoice::Modulation,
                                    ControllerChoice::Pan,
                                    ControllerChoice::Reverb,
                                    ControllerChoice::Chorus,
                                ] {
                                    ui.selectable_value(selected_controller, c, c.label());
                                }
                            });
                        ui.horizontal(|ui| match selected_controller {
                            ControllerChoice::PitchBend => {
                                ui.add(
                                    egui::Slider::new(&mut draft.pitch_bend, -2400..=2400)
                                        .show_value(false),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut draft.pitch_bend)
                                        .range(-2400..=2400),
                                );
                                ui.weak("cents");
                            }
                            ControllerChoice::Modulation => {
                                ui.add(
                                    egui::Slider::new(&mut draft.modulation, 0..=127)
                                        .show_value(false),
                                );
                                ui.add(egui::DragValue::new(&mut draft.modulation).range(0..=127));
                            }
                            ControllerChoice::Pan => {
                                ui.add(
                                    egui::Slider::new(&mut draft.pan, 0..=127).show_value(false),
                                );
                                ui.add(egui::DragValue::new(&mut draft.pan).range(0..=127));
                                ui.weak("(64 C)");
                            }
                            ControllerChoice::Reverb => {
                                ui.add(
                                    egui::Slider::new(&mut draft.reverb, 0..=127).show_value(false),
                                );
                                ui.add(egui::DragValue::new(&mut draft.reverb).range(0..=127));
                            }
                            ControllerChoice::Chorus => {
                                ui.add(
                                    egui::Slider::new(&mut draft.chorus, 0..=127).show_value(false),
                                );
                                ui.add(egui::DragValue::new(&mut draft.chorus).range(0..=127));
                            }
                        });
                    });
                    ui.end_row();

                    ui.label("Channel");
                    let ch_lbl = if draft.midi_channel_cfg < 0 {
                        auto_label.clone()
                    } else {
                        format!("Channel {}", draft.midi_channel_cfg + 1)
                    };
                    egui::ComboBox::from_id_salt((id_prefix, "midi_ch"))
                        .width(210.0)
                        .selected_text(ch_lbl)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut draft.midi_channel_cfg, -1, &auto_label);
                            for ch in 0..16i8 {
                                ui.selectable_value(
                                    &mut draft.midi_channel_cfg,
                                    ch,
                                    format!("Channel {}", ch + 1),
                                );
                            }
                        });
                    ui.end_row();
                });

            ui.add_space(10.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong(ext_label!(" MIDI"));
                ui.weak("(default 127 stays classic .tbt compatible)");
            });
            ui.add_space(4.0);
            egui::Grid::new((id_prefix, "ext_pb_grid"))
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Track Volume (CC7)");
                    ui.horizontal(|ui| {
                        let mut cc7 = draft.initial_cc7.unwrap_or(127);
                        let s_chg = ui
                            .add(egui::Slider::new(&mut cc7, 0..=127).show_value(false))
                            .changed();
                        let d_chg = ui
                            .add(egui::DragValue::new(&mut cc7).range(0..=127))
                            .changed();
                        if s_chg || d_chg {
                            draft.initial_cc7 = if cc7 == 127 { None } else { Some(cc7) };
                        }
                        if cc7 == 127 {
                            ui.weak("(Default)");
                        }
                    });
                    ui.end_row();

                    ui.label("Expression (CC11)");
                    ui.horizontal(|ui| {
                        let mut cc11 = draft.initial_cc11.unwrap_or(127);
                        let s_chg = ui
                            .add(egui::Slider::new(&mut cc11, 0..=127).show_value(false))
                            .changed();
                        let d_chg = ui
                            .add(egui::DragValue::new(&mut cc11).range(0..=127))
                            .changed();
                        if s_chg || d_chg {
                            draft.initial_cc11 = if cc11 == 127 { None } else { Some(cc11) };
                        }
                        if cc11 == 127 {
                            ui.weak("(Default)");
                        }
                    });
                    ui.end_row();
                });
        }
    }
}

fn shortcut_section(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    rows: &[(&str, &str)],
) {
    ui.heading(title);
    ui.separator();
    egui::Grid::new(id)
        .num_columns(2)
        .striped(true)
        .spacing([18.0, 6.0])
        .min_col_width(170.0)
        .show(ui, |ui| {
            for &(keys, desc) in rows {
                #[cfg(not(target_os = "macos"))]
                ui.label(egui::RichText::new(keys).strong());
                // macOS: show Mac key notation.
                #[cfg(target_os = "macos")]
                let desc = {
                    ui.label(egui::RichText::new(super::sc(keys)).strong());
                    desc.replace("(Ctrl adds", "(⌘ adds").replace("Ctrl+MouseWheel", "⌘-scroll or pinch")
                };
                ui.add(egui::Label::new(desc).wrap_mode(egui::TextWrapMode::Wrap));
                ui.end_row();
            }
        });
}

fn commit_options_draft(
    ctx: &Context,
    draft: &mut AppOptions,
    options: &mut AppOptions,
    midi: &mut MidiEngine,
) {
    for old_t in &options.themes {
        if !old_t.built_in && !draft.themes.iter().any(|nt| nt.name == old_t.name) {
            AppOptions::delete_theme_file(&old_t.name);
        }
    }
    for new_t in &draft.themes {
        let _ = AppOptions::save_theme_file(new_t);
    }
    draft.fonts.normal_size = draft.active_normal_font();
    draft.fonts.small_size = draft.active_small_font();

    let port_changed = options.preferred_midi_port != draft.preferred_midi_port;
    *options = draft.clone();
    options.save();
    apply_theme_to_egui(ctx, &options.active_colors());
    if port_changed || !midi.is_connected() {
        let _ = midi.open_port(&options.preferred_midi_port);
    }
    midi.update_metronome(options);
}

fn parse_clipboard_color(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    let hex_candidate = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix("0x"))
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if hex_candidate.len() == 6 && hex_candidate.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex_candidate[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex_candidate[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex_candidate[4..6], 16).ok()?;
        return Some([r, g, b]);
    }
    if hex_candidate.len() == 3 && hex_candidate.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex_candidate[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex_candidate[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex_candidate[2..3], 16).ok()? * 17;
        return Some([r, g, b]);
    }

    let nums: Vec<u16> = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u16>().ok())
        .collect();
    if nums.len() >= 3 && nums[0] <= 255 && nums[1] <= 255 && nums[2] <= 255 {
        return Some([nums[0] as u8, nums[1] as u8, nums[2] as u8]);
    }
    None
}

fn color_row(
    ctx: &Context,
    ui: &mut egui::Ui,
    editor: &mut EditorState,
    label: &str,
    rgb: &mut [u8; 3],
) {
    ui.label(label);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.color_edit_button_srgb(rgb);
        if ui
            .small_button(icon::COPY)
            .on_hover_text("Copy colour values")
            .clicked()
        {
            if let Ok(mut guard) = LAST_COPIED_RGB.lock() {
                *guard = Some(*rgb);
            }
            let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
            ctx.copy_text(hex.clone());
            editor.status_notice = Some(format!("Copied colour {hex}."));
        }
        if ui
            .small_button(icon::CLIPBOARD)
            .on_hover_text("Paste colour values")
            .clicked()
        {
            let parsed = read_clipboard_text_os()
                .and_then(|txt| parse_clipboard_color(&txt))
                .or_else(|| LAST_COPIED_RGB.lock().ok().and_then(|g| *g));
            if let Some(c) = parsed {
                *rgb = c;
                editor.status_notice = Some(format!(
                    "Pasted colour #{:02X}{:02X}{:02X}.",
                    c[0], c[1], c[2]
                ));
            } else {
                editor.status_notice =
                    Some("Clipboard does not contain a valid colour value.".to_string());
            }
        }
    });
}

fn fmt_ms(ms: u64) -> String {
    let mins = ms / 60_000;
    let secs = (ms % 60_000) / 1000;
    let hundredths = (ms % 1000) / 10;
    format!("{mins:02}:{secs:02}.{hundredths:02}")
}

#[cfg(not(target_os = "macos"))]
pub fn apply_theme_to_egui(ctx: &Context, colors: &ThemeColors) {
    let bg = ThemeColors::c(colors.chrome_bg);
    let surface = ThemeColors::c(colors.chrome_surface);
    let border = ThemeColors::c(colors.chrome_border);
    let text = ThemeColors::c(colors.chrome_text);
    let accent = ThemeColors::c(colors.accent);

    let mut style = (*ctx.style()).clone();
    let is_light = (colors.chrome_bg[0] as u16 + colors.chrome_bg[1] as u16 + colors.chrome_bg[2] as u16) > 384;
    let mut visuals = if is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = bg;
    visuals.window_fill = bg;
    visuals.window_stroke = egui::Stroke::new(1.0_f32, border);
    visuals.widgets.noninteractive.bg_fill = surface;
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, text);
    visuals.widgets.inactive.bg_fill = surface;
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, text);
    visuals.widgets.hovered.bg_fill = accent;
    visuals.selection.bg_fill = accent;
    style.visuals = visuals;
    ctx.set_style(style);
}

// Windows (and other non-macOS builds) keep egui's own checkbox and radio button.
#[cfg(not(target_os = "macos"))]
fn checkbox(ui: &mut egui::Ui, checked: &mut bool, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.checkbox(checked, text)
}

#[cfg(not(target_os = "macos"))]
fn radio_value<V: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut V,
    alternative: V,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    ui.radio_value(current, alternative, text)
}

/// Shifts every RGB channel by `delta` (negative = darker).
#[cfg(target_os = "macos")]
pub fn shade(c: egui::Color32, delta: i16) -> egui::Color32 {
    let f = |v: u8| (v as i16 + delta).clamp(0, 255) as u8;
    egui::Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// Maps a Rabit theme onto egui visuals with a Logic Pro / macOS look:
/// flat rounded controls, recessed fields, soft window shadows and SF-sized text.
#[cfg(target_os = "macos")]
pub fn apply_theme_to_egui(ctx: &Context, colors: &ThemeColors) {
    use egui::{CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle};

    let bg = ThemeColors::c(colors.chrome_bg);
    let surface = ThemeColors::c(colors.chrome_surface);
    let border = ThemeColors::c(colors.chrome_border);
    let text = ThemeColors::c(colors.chrome_text);
    let accent = ThemeColors::c(colors.accent);

    let mut style = (*ctx.style()).clone();
    let is_light = (colors.chrome_bg[0] as u16 + colors.chrome_bg[1] as u16 + colors.chrome_bg[2] as u16) > 384;
    let dir: i16 = if is_light { -1 } else { 1 };
    let mut v = if is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    let radius = CornerRadius::same(5);
    v.panel_fill = bg;
    v.window_fill = shade(bg, 3 * dir);
    v.window_stroke = Stroke::new(1.0_f32, border);
    v.window_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 36,
        spread: 0,
        color: egui::Color32::from_black_alpha(if is_light { 60 } else { 150 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: egui::Color32::from_black_alpha(if is_light { 45 } else { 120 }),
    };
    v.menu_corner_radius = CornerRadius::same(7);
    v.faint_bg_color = shade(bg, 5 * dir);
    v.extreme_bg_color = shade(bg, -11 * dir);
    v.code_bg_color = v.extreme_bg_color;
    v.hyperlink_color = shade(accent, 40 * dir);
    v.selection.bg_fill = accent.linear_multiply(if is_light { 0.35 } else { 0.55 });
    v.selection.stroke = Stroke::new(1.0_f32, text);
    v.text_cursor.stroke = Stroke::new(2.0_f32, accent);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;

    let hairline = shade(bg, -9 * dir);
    v.widgets.noninteractive.bg_fill = bg;
    v.widgets.noninteractive.weak_bg_fill = bg;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, shade(bg, 12 * dir));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.noninteractive.corner_radius = radius;

    v.widgets.inactive.bg_fill = surface;
    v.widgets.inactive.weak_bg_fill = surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, hairline);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.inactive.corner_radius = radius;
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = shade(surface, 10 * dir);
    v.widgets.hovered.weak_bg_fill = shade(surface, 10 * dir);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, shade(surface, 26 * dir));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, shade(text, 12 * dir));
    v.widgets.hovered.corner_radius = radius;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = shade(surface, 20 * dir);
    v.widgets.active.weak_bg_fill = shade(surface, 20 * dir);
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, shade(text, 18 * dir));
    v.widgets.active.corner_radius = radius;
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = shade(surface, 6 * dir);
    v.widgets.open.weak_bg_fill = shade(surface, 6 * dir);
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, shade(surface, 20 * dir));
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, text);
    v.widgets.open.corner_radius = radius;

    style.visuals = v;
    style.spacing.button_padding = egui::vec2(9.0, 3.0);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, 22.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.menu_margin = Margin::same(5);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.text_styles = [
        (TextStyle::Small, FontId::new(10.5, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Heading, FontId::new(16.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    ctx.set_style(style);
    super::widgets::set_accent(ctx, accent);
}
