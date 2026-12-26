use crate::editor::{
    EditorState, FadeShape, MidiExistingPlacement, MidiImportDest, MidiImportMapping,
};
use crate::ipc::read_clipboard_text_os;
#[cfg(not(target_os = "macos"))]
use crate::midi::{probe_rsynth_pipe, MidiEngine, RSYNTH_PIPE_PORT_NAME};
#[cfg(target_os = "macos")]
use crate::midi::{MidiEngine, BUILTIN_SYNTH_PORT_NAME};
#[cfg(target_os = "macos")]
use super::mac_widgets::checkbox;
use crate::midi2tab::{
    configure_auto_new_track, retarget_clipboard_spaces, MergeDestMode, MergeSourceAction,
    MidiImportSettings, SmfTrackInfo, MAX_RABIT_TRACKS,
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
use crate::skills::{
    default_param_values, load_all_skills, open_folder_in_os, parse_note_name, run_skill_on_song,
    save_skill_json, LoadedSkill, SkillOutputMode, SkillParamKind, SkillScope,
};
use crate::musicxml_export::{
    export_musicxml_string, suggest_standard_clef, suggest_track_mode, MusicXmlClef,
    MusicXmlExportOptions, MusicXmlTrackMode,
};
use crate::tbt::{export_ascii_text, export_midi_bytes};
use crate::theme::{
    builtin_themes, AppOptions, MidiImportTuningMode, MidiImportUserTuningMode, Theme, ThemeColors,
    UserTuningPreset,
};
use crate::ui::canvas::CanvasScrollState;
use crate::ui::widgets::{
    form_label, modern_body, modern_checkbox, modern_combo, modern_footer, modern_number_box,
    modern_primary_button, modern_searchable_combo, modern_searchable_combo_resp,
    modern_secondary_button, modern_section_header, modern_slider_f32, modern_slider_f64,
    modern_slider_i16, modern_slider_u8, modern_tabs, modern_text_input, modern_window,
    fs, modern_window_resizable, px, ThemePalette, DIALOG_PAD_2X,
};
use crate::delay::{DelayFx, DelayTime, MAX_MS, MIN_MS, NOTE_TIMES};
use egui::Context;
use egui_phosphor::regular as icon;
use midly::Smf;
use std::collections::BTreeMap;
use std::path::PathBuf;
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
pub enum MidiImportSubTab {
    GeneralTiming,
    GuitarFingering,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperTab {
    Chord,
    Scale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    ImportDroppedMidi {
        path: PathBuf,
        as_new_song: bool,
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

#[derive(Clone, Debug)]
pub struct MergeTracksState {
    pub source_checked: Vec<bool>,
    pub merge_fx: bool,
    pub source_action: MergeSourceAction,
    pub dest_mode: MergeDestMode,
    pub custom_track: Option<Track>,
    pub editing_custom: Option<NewTrackEditorState>,
}

#[derive(Clone, Debug)]
pub struct SkillsDialogState {
    pub skills: Vec<LoadedSkill>,
    pub warnings: Vec<String>,
    pub selected_idx: usize,
    pub search: String,
    pub scope: SkillScope,
    pub param_values: BTreeMap<String, String>,
    pub preview_lines: Vec<String>,
    pub status_error: Option<String>,
    pub status_info: Option<String>,
}

impl SkillsDialogState {
    pub fn open(has_selection: bool) -> Self {
        let (skills, warnings) = load_all_skills();
        let (scope, param_values) = if let Some(first) = skills.first() {
            let s = match first.spec.default_scope {
                SkillScope::Selection if !has_selection => SkillScope::Track,
                other => other,
            };
            (s, default_param_values(&first.spec))
        } else {
            (
                if has_selection {
                    SkillScope::Selection
                } else {
                    SkillScope::Track
                },
                BTreeMap::new(),
            )
        };
        Self {
            skills,
            warnings,
            selected_idx: 0,
            search: String::new(),
            scope,
            param_values,
            preview_lines: Vec::new(),
            status_error: None,
            status_info: None,
        }
    }

    pub fn select_skill(&mut self, idx: usize, has_selection: bool) {
        if let Some(loaded) = self.skills.get(idx) {
            self.selected_idx = idx;
            self.scope = match loaded.spec.default_scope {
                SkillScope::Selection if !has_selection => SkillScope::Track,
                other => other,
            };
            self.param_values = default_param_values(&loaded.spec);
            self.preview_lines.clear();
            self.status_error = None;
            self.status_info = None;
        }
    }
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
    ExtDelay,
    ExtTitle,
    ExtColor,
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
        en_ext_delay: bool,
        ext_delay_val: DelayFx,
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
    MergeTracks(MergeTracksState),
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
        track_names: Vec<String>,
    },
    ExportMusicXml {
        selected_tracks: Vec<bool>,
        include_muted: bool,
        include_repeats: bool,
        default_file_name: String,
        track_modes: Vec<MusicXmlTrackMode>,
        track_clefs: Vec<MusicXmlClef>,
        track_octave_shifts: Vec<i8>,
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
    Skills(SkillsDialogState),
    ConfirmRemoveUnusedBars {
        bar_count: usize,
    },
    ConfirmDroppedMidi {
        path: PathBuf,
        file_name: String,
    },
}

impl Default for ActiveDialog {
    fn default() -> Self {
        Self::None
    }
}

/// Leaves Return to this widget instead of the dialog's default button (macOS only;
/// elsewhere Return doesn't press it).
fn keep_return(_response: &egui::Response) {
    #[cfg(target_os = "macos")]
    crate::ui::mac_dialog::keep_return(_response);
}

/// The Delay section of the Track Effects dialog.
fn delay_controls(
    ui: &mut egui::Ui,
    palette: &ThemePalette,
    enabled: &mut bool,
    fx: &mut DelayFx,
    focus_req: TrackEffectFocus,
) {
    ui.add_space(6.0);
    let head = modern_checkbox(ui, palette, enabled, "Delay [Y]: repeats each note from here on");
    if focus_req == TrackEffectFocus::ExtDelay {
        head.scroll_to_me(None);
    }
    if !*enabled {
        return;
    }
    egui::Grid::new("fx_delay_grid")
        .num_columns(4)
        .spacing([12.0, 10.0])
        .show(ui, |ui| {
            form_label(ui, palette, "Time");
            let current = fx.time_label();
            let shown = if matches!(fx.time, DelayTime::Ms(_)) { "Milliseconds" } else { current.as_str() };
            modern_combo(ui, palette, "fx_delay_time", px(170.0), shown, |ui| {
                for (i, (_, label, _)) in NOTE_TIMES.iter().enumerate() {
                    ui.selectable_value(&mut fx.time, DelayTime::Note(i), *label);
                }
                let is_ms = matches!(fx.time, DelayTime::Ms(_));
                if ui.selectable_label(is_ms, "Milliseconds").clicked() && !is_ms {
                    fx.time = DelayTime::Ms(350);
                }
            });
            if let DelayTime::Ms(ms) = &mut fx.time {
                ui.horizontal(|ui| {
                    modern_number_box(ui, palette, ms, MIN_MS..=MAX_MS, px(64.0));
                    form_label(ui, palette, "ms");
                });
            } else {
                ui.label("");
            }
            modern_checkbox(ui, palette, &mut fx.ping_pong, "Ping pong (left / right)");
            ui.end_row();

            form_label(ui, palette, "Feedback");
            modern_slider_u8(ui, palette, &mut fx.feedback, 0, 100, px(170.0));
            modern_number_box(ui, palette, &mut fx.feedback, 0..=100, px(64.0));
            form_label(ui, palette, "How long the repeats last");
            ui.end_row();

            form_label(ui, palette, "Mix");
            modern_slider_u8(ui, palette, &mut fx.mix, 0, 100, px(170.0));
            modern_number_box(ui, palette, &mut fx.mix, 0..=100, px(64.0));
            form_label(ui, palette, "Volume of the first repeat");
            ui.end_row();
        });
    let levels = fx.levels();
    let summary = if levels.is_empty() {
        "Off: notes from here on have no repeats.".to_string()
    } else {
        let shown: Vec<String> = levels
            .iter()
            .take(6)
            .map(|l| format!("{}%", (l * 100.0).round().max(1.0)))
            .collect();
        format!(
            "{} repeat{}: {}{}",
            levels.len(),
            if levels.len() == 1 { "" } else { "s" },
            shown.join(", "),
            if levels.len() > 6 { "…" } else { "" }
        )
    };
    form_label(ui, palette, &summary);
}

pub fn render_active_dialog(
    ctx: &Context,
    dlg: &mut ActiveDialog,
    editor: &mut EditorState,
    options: &mut AppOptions,
    midi: &mut MidiEngine,
    scroll: &mut CanvasScrollState,
    logo_tex: Option<&egui::TextureHandle>,
    logo_anim: &mut crate::ui::LogoAnim,
) -> DialogAction {
    let mut close = false;
    let mut open_help_shortcuts = false;
    let mut next_error: Option<String> = None;
    let mut next_dialog: Option<ActiveDialog> = None;
    let mut dialog_action = DialogAction::None;
    let palette = ThemePalette::from_colors(&options.active_colors());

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
            let mut ok_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_title_comments_win"),
                "Title & Song Information",
                540.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        egui::ScrollArea::vertical()
                            .id_salt("title_comments_scroll")
                            .max_height(px(500.0))
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                if editor.song.ext_integrity_status == IntegrityStatus::Modified {
                                    egui::Frame::new()
                                        .fill(palette.input_bg)
                                        .stroke(egui::Stroke::new(
                                            1.2_f32,
                                            egui::Color32::from_rgb(245, 158, 11),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(4))
                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.horizontal_top(|ui| {
                                                ui.label(
                                                    egui::RichText::new(icon::WARNING)
                                                        .color(egui::Color32::from_rgb(245, 158, 11)),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        if cfg!(target_os = "macos") { "Layout changed outside this app: extended sections and track effects may be shifted." } else { "Layout changed outside Rabit: extended sections and track effects may be shifted." },
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                                );
                                            });
                                            if modern_secondary_button(
                                                ui,
                                                &palette,
                                                "Re-anchor to current layout",
                                            )
                                            .clicked()
                                            {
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
                                    ui.add_space(4.0);
                                }

                                let field_w = (inner_w - px(110.0)).max(200.0);
                                egui::Grid::new("meta_grid")
                                    .num_columns(2)
                                    .spacing([10.0, 5.0])
                                    .show(ui, |ui| {
                                        form_label(ui, &palette, "Title:");
                                        modern_text_input(ui, &palette, &mut meta.title, field_w, "");
                                        ui.end_row();
                                        form_label(ui, &palette, "Artist:");
                                        modern_text_input(ui, &palette, &mut meta.artist, field_w, "");
                                        ui.end_row();
                                        form_label(ui, &palette, "Album:");
                                        modern_text_input(ui, &palette, &mut meta.album, field_w, "");
                                        ui.end_row();
                                        form_label(ui, &palette, "Transcribed By:");
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut meta.transcribed_by,
                                            field_w,
                                            "",
                                        );
                                        ui.end_row();
                                    });
                                ui.add_space(4.0);
                                let comment_max_h =
                                    ui.text_style_height(&egui::TextStyle::Body) * 9.0 + 12.0;
                                form_label(ui, &palette, "Comments:");
                                egui::Frame::new()
                                    .fill(palette.input_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
                                    .corner_radius(egui::CornerRadius::same(4))
                                    .inner_margin(egui::Margin::symmetric(6, 4))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("native_comment_scroll")
                                            .max_height(comment_max_h)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                let field = ui.add(
                                                    egui::TextEdit::multiline(&mut meta.comment)
                                                        .frame(false)
                                                        .desired_rows(3)
                                                        .desired_width(f32::INFINITY),
                                                );
                                                keep_return(&field);
                                            });
                                    });

                                modern_section_header(
                                    ui,
                                    &palette,
                                    ext_label!(" Metadata"),
                                    Some("Saved in .tbt comment; optional"),
                                    true,
                                );
                                egui::Grid::new("ext_meta_grid")
                                    .num_columns(2)
                                    .spacing([10.0, 5.0])
                                    .show(ui, |ui| {
                                        form_label(ui, &palette, "Year:");
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut meta.ext_meta.year,
                                            field_w,
                                            "",
                                        );
                                        ui.end_row();
                                        form_label(ui, &palette, "Genre:");
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut meta.ext_meta.genre,
                                            field_w,
                                            "",
                                        );
                                        ui.end_row();
                                        form_label(ui, &palette, "URL:");
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut meta.ext_meta.url,
                                            field_w,
                                            "",
                                        );
                                        ui.end_row();
                                        form_label(ui, &palette, "Copyright:");
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut meta.ext_meta.copyright,
                                            field_w,
                                            "",
                                        );
                                        ui.end_row();
                                        form_label(ui, &palette, "Decimal BPM:");
                                        ui.horizontal(|ui| {
                                            modern_text_input(
                                                ui,
                                                &palette,
                                                bpm_decimal_text,
                                                px(92.0),
                                                &format!("{}", editor.song.initial_tempo),
                                            );
                                            ui.label(
                                                egui::RichText::new(
                                                    "Overrides integer BPM (30.0–500.0)",
                                                )
                                                .size(fs(11.0))
                                                .color(palette.text_muted),
                                            );
                                        });
                                        ui.end_row();
                                    });
                                ui.add_space(2.0);
                                form_label(ui, &palette, "Extended Notes:");
                                egui::Frame::new()
                                    .fill(palette.input_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
                                    .corner_radius(egui::CornerRadius::same(4))
                                    .inner_margin(egui::Margin::symmetric(6, 4))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("ext_notes_scroll")
                                            .max_height(comment_max_h)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                let field = ui.add(
                                                    egui::TextEdit::multiline(
                                                        &mut meta.ext_meta.notes,
                                                    )
                                                    .frame(false)
                                                    .desired_rows(2)
                                                    .desired_width(f32::INFINITY),
                                                );
                                                keep_return(&field);
                                            });
                                    });

                                modern_section_header(
                                    ui,
                                    &palette,
                                    "Sections",
                                    Some("Markers shown along the top ruler"),
                                    true,
                                );
                                let mut remove_idx: Option<usize> = None;
                                let mut jump_space: Option<usize> = None;
                                let max_space = editor.song.plain_space_count;
                                for (idx, sec) in sections.iter_mut().enumerate() {
                                    ui.horizontal(|ui| {
                                        let bar_num = editor.song.bar_number_for_plain(sec.space);
                                        ui.label(
                                            egui::RichText::new(format!("B{bar_num}"))
                                                .size(fs(11.5))
                                                .color(palette.text_muted),
                                        );
                                        modern_number_box(
                                            ui,
                                            &palette,
                                            &mut sec.space,
                                            0..=max_space,
                                            px(68.0),
                                        );
                                        modern_text_input(ui, &palette, &mut sec.name, px(140.0), "");
                                        let mut rgb = sec
                                            .color
                                            .as_deref()
                                            .and_then(parse_hex_rgb)
                                            .unwrap_or([99, 102, 241]);
                                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                                            sec.color = Some(format!(
                                                "#{:02X}{:02X}{:02X}",
                                                rgb[0], rgb[1], rgb[2]
                                            ));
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

                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    modern_text_input(
                                        ui,
                                        &palette,
                                        new_section_name,
                                        px(136.0),
                                        "Verse, Chorus...",
                                    );
                                    modern_number_box(
                                        ui,
                                        &palette,
                                        new_section_space,
                                        0..=max_space,
                                        px(64.0),
                                    );
                                    if ui.small_button("Use Cursor").clicked() {
                                        *new_section_space = editor.current_track().map_or(
                                            0,
                                            |t| t.track_space_to_plain(editor.cursor.space_idx),
                                        );
                                    }
                                    modern_text_input(
                                        ui,
                                        &palette,
                                        new_section_color,
                                        px(76.0),
                                        "#RRGGBB",
                                    );
                                    if modern_secondary_button(ui, &palette, "Add").clicked() {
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

                                ui.add_space(6.0);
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
                                    palette.text_muted
                                };
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Extended comment size: {est_bytes} / {MAX_COMMENT_BYTES} bytes ({pct:.1}%)"
                                    ))
                                    .size(fs(11.0))
                                    .color(budget_col),
                                );
                            });
                    });

                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "OK").clicked() {
                            ok_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if ok_clicked {
                let parsed_bpm = if bpm_decimal_text.trim().is_empty() {
                    Ok(None)
                } else {
                    match bpm_decimal_text.trim().parse::<f64>() {
                        Ok(v) if v.is_finite() && (30.0..=500.0).contains(&v) => Ok(Some(v)),
                        _ => Err("Decimal BPM must be a number between 30.0 and 500.0.".to_string()),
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
                        let uses_ext = !next_meta.ext_meta.is_empty() || !next_sections.is_empty();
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
            } else if cancel_clicked || win_closed {
                close = true;
            }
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
            let mut ok_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_track_props_win"),
                &title,
                500.0,
                |ui, win_w| {
                    render_track_properties_tabs(
                        ui,
                        &palette,
                        win_w,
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
                        modern_body(ui, 14, 6, |ui| {
                            egui::Frame::new()
                                .fill(palette.input_bg)
                                .stroke(egui::Stroke::new(
                                    1.2_f32,
                                    egui::Color32::from_rgb(239, 68, 68),
                                ))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(10, 8))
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
                        });
                    }

                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "OK").clicked() {
                            ok_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );

            if win_closed || cancel_clicked {
                close = true;
            }
            if ok_clicked {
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
            en_ext_delay,
            ext_delay_val,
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
                    } else if i.key_pressed(egui::Key::Y) {
                        TrackEffectFocus::ExtDelay
                    } else if i.key_pressed(egui::Key::N) {
                        TrackEffectFocus::ExtTitle
                    } else if i.key_pressed(egui::Key::K) {
                        TrackEffectFocus::ExtColor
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
                TrackEffectFocus::ExtDelay => *en_ext_delay = true,
                TrackEffectFocus::ExtTitle => *en_ext_title = true,
                TrackEffectFocus::ExtColor => *en_ext_color = true,
                TrackEffectFocus::Controller | TrackEffectFocus::None => {}
            }

            let had_kb_input = ctx.wants_keyboard_input();
            let enter_pressed = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let mut any_input_confirmed = false;

            let mut ok_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_track_effects_win"),
                &format!("Create Track Effects — Track {} Space {}", ti + 1, sp + 1),
                740.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.columns(2, |cols| {
                            // Left column: General
                            modern_section_header(&mut cols[0], &palette, "General", None, false);
                            cols[0].add_space(6.0);

                            cols[0].horizontal(|ui| {
                                modern_checkbox(ui, &palette, en_tempo, "Tempo (T):");
                                let r = ui
                                    .add_enabled_ui(*en_tempo, |ui| {
                                        modern_number_box(ui, &palette, tempo_val, 30..=500, px(68.0))
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::Tempo {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                if ui
                                    .add_enabled_ui(*en_tempo, |ui| {
                                        modern_secondary_button(ui, &palette, "Tap...")
                                    })
                                    .inner
                                    .clicked()
                                {
                                    *tap_open = !*tap_open;
                                }
                            });
                            if *en_tempo && *tap_open {
                                cols[0].horizontal(|ui| {
                                    ui.add_space(24.0);
                                    if modern_secondary_button(ui, &palette, "Tap Tempo").clicked() {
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
                                                *tempo_val =
                                                    (60.0 / avg).round().clamp(30.0, 500.0) as u16;
                                            }
                                        }
                                        *last_tap = Some(now);
                                    }
                                    if modern_secondary_button(ui, &palette, "Reset").clicked() {
                                        *last_tap = None;
                                        tap_intervals.clear();
                                    }
                                });
                            }

                            cols[0].add_space(6.0);
                            cols[0].horizontal(|ui| {
                                modern_checkbox(ui, &palette, en_instr, "Instrument (I):");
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
                                        let items: Vec<(u8, String)> = if is_ch10 {
                                            GM_DRUM_KITS
                                                .iter()
                                                .map(|&(i, n)| {
                                                    (i, format!("{} {i}: {n}", gm_drum_kit_emoji(i)))
                                                })
                                                .collect()
                                        } else {
                                            GM_INSTRUMENTS
                                                .iter()
                                                .enumerate()
                                                .map(|(i, n)| {
                                                    (
                                                        i as u8,
                                                        format!(
                                                            "{} {i}: {n}",
                                                            gm_instrument_emoji(i as u8)
                                                        ),
                                                    )
                                                })
                                                .collect()
                                        };
                                        let (_changed, btn_resp) = modern_searchable_combo_resp(
                                            ui,
                                            &palette,
                                            "fx_prog_combo",
                                            px(210.0),
                                            format!("{cur_em} {}: {cur_n}", *prog_val),
                                            prog_val,
                                            &items,
                                        );
                                        btn_resp
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::Instrument && combo_resp.enabled()
                                {
                                    combo_resp.request_focus();
                                }
                            });
                            cols[0].horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.add_enabled_ui(*en_instr, |ui| {
                                    modern_checkbox(ui, &palette, let_ring, "Let Notes Ring");
                                });
                            });
                            cols[0].horizontal(|ui| {
                                ui.add_space(24.0);
                                ui.add_enabled_ui(*en_instr, |ui| {
                                    modern_checkbox(ui, &palette, use_bank, "Select Bank:");
                                });
                                let r = ui
                                    .add_enabled_ui(*en_instr && *use_bank, |ui| {
                                        modern_number_box(ui, &palette, bank_val, 0..=127, px(62.0))
                                    })
                                    .inner;
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                            });

                            cols[0].add_space(8.0);
                            cols[0].horizontal(|ui| {
                                modern_checkbox(ui, &palette, en_volume, "Volume (V):");
                                ui.add_enabled_ui(*en_volume, |ui| {
                                    modern_slider_u8(ui, &palette, vol_val, 0, 127, px(132.0));
                                });
                                let r = ui
                                    .add_enabled_ui(*en_volume, |ui| {
                                        modern_number_box(ui, &palette, vol_val, 0..=127, px(58.0))
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::Volume {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                            });

                            cols[0].add_space(8.0);
                            if modern_checkbox(&mut cols[0], &palette, stroke_down, "Stroke Down")
                                .changed()
                                && *stroke_down
                            {
                                *stroke_up = false;
                            }
                            if modern_checkbox(&mut cols[0], &palette, stroke_up, "Stroke Up")
                                .changed()
                                && *stroke_up
                            {
                                *stroke_down = false;
                            }

                            // Right column: MIDI Controllers
                            modern_section_header(
                                &mut cols[1],
                                &palette,
                                "MIDI Controllers",
                                None,
                                false,
                            );
                            cols[1].add_space(6.0);

                            egui::Grid::new("fx_ctrl_grid")
                                .num_columns(3)
                                .spacing([10.0, 10.0])
                                .show(&mut cols[1], |ui| {
                                    modern_checkbox(ui, &palette, en_pitch_bend, "Pitch Bend (B):");
                                    ui.add_enabled_ui(*en_pitch_bend, |ui| {
                                        modern_slider_i16(
                                            ui,
                                            &palette,
                                            pb_val,
                                            -2400,
                                            2400,
                                            px(136.0),
                                        );
                                    });
                                    let r = ui
                                        .add_enabled_ui(*en_pitch_bend, |ui| {
                                            modern_number_box(
                                                ui,
                                                &palette,
                                                pb_val,
                                                -2400..=2400,
                                                px(64.0),
                                            )
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::PitchBend {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    ui.end_row();

                                    modern_checkbox(ui, &palette, en_modulation, "Modulation (M):");
                                    ui.add_enabled_ui(*en_modulation, |ui| {
                                        modern_slider_u8(ui, &palette, mod_val, 0, 127, px(136.0));
                                    });
                                    let r = ui
                                        .add_enabled_ui(*en_modulation, |ui| {
                                            modern_number_box(ui, &palette, mod_val, 0..=127, px(64.0))
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::Modulation {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    ui.end_row();

                                    modern_checkbox(ui, &palette, en_pan, "Pan (P):");
                                    ui.add_enabled_ui(*en_pan, |ui| {
                                        modern_slider_u8(ui, &palette, pan_val, 0, 127, px(136.0));
                                    });
                                    let r = ui
                                        .add_enabled_ui(*en_pan, |ui| {
                                            modern_number_box(ui, &palette, pan_val, 0..=127, px(64.0))
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::Pan
                                        || focus_req == TrackEffectFocus::Controller
                                    {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    ui.end_row();

                                    modern_checkbox(ui, &palette, en_reverb, "Reverb (R):");
                                    ui.add_enabled_ui(*en_reverb, |ui| {
                                        modern_slider_u8(ui, &palette, reverb_val, 0, 127, px(136.0));
                                    });
                                    let r = ui
                                        .add_enabled_ui(*en_reverb, |ui| {
                                            modern_number_box(
                                                ui,
                                                &palette,
                                                reverb_val,
                                                0..=127,
                                                px(64.0),
                                            )
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::Reverb {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    ui.end_row();

                                    modern_checkbox(ui, &palette, en_chorus, "Chorus (C):");
                                    ui.add_enabled_ui(*en_chorus, |ui| {
                                        modern_slider_u8(ui, &palette, chorus_val, 0, 127, px(136.0));
                                    });
                                    let r = ui
                                        .add_enabled_ui(*en_chorus, |ui| {
                                            modern_number_box(
                                                ui,
                                                &palette,
                                                chorus_val,
                                                0..=127,
                                                px(64.0),
                                            )
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::Chorus {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                    ui.end_row();
                                });
                        });

                        modern_section_header(
                            ui,
                            &palette,
                            ext_label!(""),
                            Some("Corner pip & subtle tint below track; ignored by original TabIt"),
                            true,
                        );
                        ui.add_space(4.0);
                        egui::Grid::new("fx_ext_grid")
                            .num_columns(3)
                            .spacing([12.0, 10.0])
                            .show(ui, |ui| {
                                modern_checkbox(
                                    ui,
                                    &palette,
                                    en_ext_cc7,
                                    "Track Volume (CC7) [L]:",
                                );
                                ui.add_enabled_ui(*en_ext_cc7, |ui| {
                                    modern_slider_u8(ui, &palette, ext_cc7_val, 0, 127, px(180.0));
                                });
                                let r = ui
                                    .add_enabled_ui(*en_ext_cc7, |ui| {
                                        modern_number_box(ui, &palette, ext_cc7_val, 0..=127, px(64.0))
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::ExtCc7 {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                modern_checkbox(
                                    ui,
                                    &palette,
                                    en_ext_cc11,
                                    "Expression (CC11) [E]:",
                                );
                                ui.add_enabled_ui(*en_ext_cc11, |ui| {
                                    modern_slider_u8(ui, &palette, ext_cc11_val, 0, 127, px(180.0));
                                });
                                let r = ui
                                    .add_enabled_ui(*en_ext_cc11, |ui| {
                                        modern_number_box(ui, &palette, ext_cc11_val, 0..=127, px(64.0))
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::ExtCc11 {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.end_row();

                                modern_checkbox(
                                    ui,
                                    &palette,
                                    en_ext_title,
                                    "Track Title Change [N]:",
                                );
                                let r = ui
                                    .add_enabled_ui(*en_ext_title, |ui| {
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            ext_title_val,
                                            px(200.0),
                                            "blank = revert to default",
                                        )
                                    })
                                    .inner;
                                if focus_req == TrackEffectFocus::ExtTitle {
                                    r.request_focus();
                                }
                                if enter_pressed && r.lost_focus() {
                                    any_input_confirmed = true;
                                }
                                ui.label("");
                                ui.end_row();

                                modern_checkbox(
                                    ui,
                                    &palette,
                                    en_ext_color,
                                    "Track Color Change [K]:",
                                );
                                ui.horizontal(|ui| {
                                    let mut rgb =
                                        parse_hex_rgb(ext_color_val).unwrap_or([99, 102, 241]);
                                    let r = ui
                                        .add_enabled_ui(*en_ext_color, |ui| {
                                            if ui.color_edit_button_srgb(&mut rgb).changed() {
                                                *ext_color_val = format!(
                                                    "#{:02X}{:02X}{:02X}",
                                                    rgb[0], rgb[1], rgb[2]
                                                );
                                            }
                                            let r = modern_text_input(
                                                ui,
                                                &palette,
                                                ext_color_val,
                                                px(96.0),
                                                "#RRGGBB",
                                            );
                                            if modern_secondary_button(ui, &palette, "Revert")
                                                .on_hover_text("Revert to track default color")
                                                .clicked()
                                            {
                                                ext_color_val.clear();
                                            }
                                            r
                                        })
                                        .inner;
                                    if focus_req == TrackEffectFocus::ExtColor {
                                        r.request_focus();
                                    }
                                    if enter_pressed && r.lost_focus() {
                                        any_input_confirmed = true;
                                    }
                                });
                                ui.label("");
                                ui.end_row();
                            });
                        delay_controls(ui, &palette, en_ext_delay, ext_delay_val, focus_req);
                    });

                    modern_footer(ui, &palette, win_w, |ui| {
                        let ok_resp = modern_primary_button(ui, &palette, "OK");
                        if enter_pressed
                            && !ctx.wants_keyboard_input()
                            && (any_input_confirmed || had_kb_input)
                        {
                            ok_resp.request_focus();
                        }
                        if ok_resp.clicked() {
                            ok_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );

            if win_closed || cancel_clicked {
                close = true;
            }
            if ok_clicked {
                let parsed_ext_color = if *en_ext_color && !ext_color_val.trim().is_empty() {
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
                            || *en_ext_delay
                            || *en_ext_title
                            || *en_ext_color;
                        if let Some(tr) = editor.song.tracks.get_mut(ti) {
                            let plain = tr.track_space_to_plain(sp);
                            if *en_ext_cc7 {
                                tr.ext_cc7.insert(sp, (*ext_cc7_val).min(127));
                                editor.last_track_fx_id = Some(track_fx::EXT_CC7);
                            } else {
                                tr.ext_cc7.remove(&sp);
                            }
                            if *en_ext_cc11 {
                                tr.ext_cc11.insert(sp, (*ext_cc11_val).min(127));
                                editor.last_track_fx_id = Some(track_fx::EXT_CC11);
                            } else {
                                tr.ext_cc11.remove(&sp);
                            }
                            if *en_ext_delay {
                                tr.ext_delay.insert(sp, *ext_delay_val);
                                editor.last_track_fx_id = Some(track_fx::EXT_DELAY);
                            } else {
                                tr.ext_delay.remove(&sp);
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
                                summary: "Extended track effects (CC7, CC11, delay, title change, or color change) were applied at this space.".to_string(),
                            });
                        } else {
                            close = true;
                        }
                    }
                }
            }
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
            let has_atr = editor.selection_contains_atr();
            if has_atr {
                *increase_res = false;
            }
            let mut ok_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_fade_slide_win"),
                "Fade / Slide Track Effect",
                460.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        ui.horizontal_top(|ui| {
                            // Left Column: Fade target checkboxes
                            ui.vertical(|ui| {
                                ui.set_width(px(172.0));
                                modern_section_header(ui, &palette, "Fade", None, false);
                                let mut cc_changed = false;
                                cc_changed |=
                                    modern_checkbox(ui, &palette, fade_volume, "Volume").changed();
                                cc_changed |=
                                    modern_checkbox(ui, &palette, fade_pan, "Pan").changed();
                                cc_changed |=
                                    modern_checkbox(ui, &palette, fade_modulation, "Modulation")
                                        .changed();
                                cc_changed |=
                                    modern_checkbox(ui, &palette, fade_reverb, "Reverb").changed();
                                cc_changed |=
                                    modern_checkbox(ui, &palette, fade_chorus, "Chorus").changed();
                                modern_section_header(ui, &palette, ext_label!(""), None, true);
                                cc_changed |= modern_checkbox(
                                    ui,
                                    &palette,
                                    fade_ext_cc7,
                                    "Track Volume (CC7)",
                                )
                                .changed();
                                cc_changed |= modern_checkbox(
                                    ui,
                                    &palette,
                                    fade_ext_cc11,
                                    "Expression (CC11)",
                                )
                                .changed();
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
                                let (sep_r, _) = ui.allocate_exact_size(
                                    egui::Vec2::new(164.0, 1.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().line_segment(
                                    [sep_r.left_center(), sep_r.right_center()],
                                    egui::Stroke::new(1.0_f32, palette.border_subtle),
                                );
                                ui.add_space(2.0);
                                if modern_checkbox(ui, &palette, fade_pitch_bend, "Pitch Bend")
                                    .changed()
                                    && *fade_pitch_bend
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
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        form_label(ui, &palette, "From");
                                        let from_resp = modern_number_box(
                                            ui,
                                            &palette,
                                            from_val,
                                            val_range.clone(),
                                            px(82.0),
                                        );
                                        if *fade_pitch_bend && from_resp.drag_stopped() {
                                            *from_val = ((*from_val as f32 / 50.0).round() as i32
                                                * 50)
                                                .clamp(-2400, 2400);
                                        }
                                    });
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("->")
                                            .strong()
                                            .color(palette.text_muted),
                                    );
                                    ui.add_space(6.0);
                                    ui.vertical(|ui| {
                                        form_label(ui, &palette, "To");
                                        let to_resp = modern_number_box(
                                            ui,
                                            &palette,
                                            to_val,
                                            val_range,
                                            px(82.0),
                                        );
                                        if *fade_pitch_bend && to_resp.drag_stopped() {
                                            *to_val = ((*to_val as f32 / 50.0).round() as i32
                                                * 50)
                                                .clamp(-2400, 2400);
                                        }
                                    });
                                });

                                ui.add_space(6.0);
                                let _res_cb = ui
                                    .add_enabled_ui(!has_atr, |ui| {
                                        modern_checkbox(
                                            ui,
                                            &palette,
                                            increase_res,
                                            "Increase Resolution by:",
                                        )
                                    })
                                    .inner
                                    .on_hover_text(
                                        "Creates an Alternate-Time Region subdividing the selection for smoother steps",
                                    )
                                    .on_disabled_hover_text(
                                        "Disabled because selection already contains an Alternate-Time Region",
                                    );
                                ui.horizontal(|ui| {
                                    ui.add_enabled_ui(*increase_res && !has_atr, |ui| {
                                        modern_slider_u8(
                                            ui, &palette, res_mult, 2, 10, px(148.0),
                                        );
                                        modern_number_box(
                                            ui, &palette, res_mult, 2..=10, px(50.0),
                                        );
                                        ui.label(
                                            egui::RichText::new("x")
                                                .size(fs(12.0))
                                                .color(palette.text_muted),
                                        );
                                    });
                                });

                                ui.add_space(6.0);
                                modern_section_header(ui, &palette, "Shape", None, true);
                                ui.horizontal(|ui| {
                                    ui.radio_value(shape, FadeShape::Linear, "Linear")
                                        .on_hover_text("Constant rate of change from start to end");
                                    ui.radio_value(shape, FadeShape::Accel, "Accel").on_hover_text(
                                        "Starts gradually and changes faster toward the end",
                                    );
                                    ui.radio_value(shape, FadeShape::Decel, "Decel").on_hover_text(
                                        "Changes quickly at first and eases smoothly into the end",
                                    );
                                });
                            });
                        });
                    });

                    let any_selected = *fade_volume
                        || *fade_pan
                        || *fade_modulation
                        || *fade_reverb
                        || *fade_chorus
                        || *fade_ext_cc7
                        || *fade_ext_cc11
                        || *fade_pitch_bend;
                    modern_footer(ui, &palette, win_w, |ui| {
                        if ui
                            .add_enabled_ui(any_selected, |ui| {
                                modern_primary_button(ui, &palette, "OK")
                            })
                            .inner
                            .clicked()
                        {
                            ok_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if ok_clicked {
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
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::Tempo {
            bpm,
            apply_initial,
            last_tap,
            tap_intervals,
        } => {
            let mut apply_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_tempo_win"),
                "Tempo & Tap Tempo",
                360.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        form_label(ui, &palette, "Tempo (BPM):");
                        ui.horizontal(|ui| {
                            let mut bpm_i16 = *bpm as i16;
                            if modern_slider_i16(ui, &palette, &mut bpm_i16, 30, 500, px(240.0))
                                .changed()
                            {
                                *bpm = bpm_i16.clamp(30, 500) as u16;
                            }
                            modern_number_box(ui, &palette, bpm, 30..=500, px(68.0));
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            if modern_secondary_button(
                                ui,
                                &palette,
                                "Tap Tempo (Click Repeatedly)",
                            )
                            .clicked()
                            {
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
                                        *bpm = (60.0 / avg).round().clamp(30.0, 500.0) as u16;
                                    }
                                }
                                *last_tap = Some(now);
                            }
                            if modern_secondary_button(ui, &palette, "Reset").clicked() {
                                *last_tap = None;
                                tap_intervals.clear();
                            }
                        });
                        ui.add_space(4.0);
                        ui.radio_value(apply_initial, true, "Update Song Initial Tempo");
                        ui.radio_value(apply_initial, false, "Insert Tempo Effect at Cursor");
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Apply").clicked() {
                            apply_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if apply_clicked {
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
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::Options {
            tab,
            draft,
            new_theme_name,
        } => {
            let mut save_clicked = false;
            let mut apply_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_options_win"),
                if cfg!(target_os = "macos") { "Downstroke Settings & About" } else { "Rabit Options & About" },
                820.0,
                |ui, win_w| {
                    let left_w = px(548.0_f32);
                    let right_w = (win_w - left_w).max(220.0);
                    let mut left_bottom_y = 0.0_f32;
                    let mut pane_top_y = 0.0_f32;

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;

                        // Left Pane: Attached Folder Tabs + Settings Body
                        let left_resp = ui
                            .vertical(|ui| {
                                    ui.set_width(left_w);
                                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                                    modern_tabs(
                                        ui,
                                        &palette,
                                        "rabit_options_tabs",
                                        left_w,
                                        &[
                                            (OptionsTab::General, "General"),
                                            (OptionsTab::Colors, "Colors & Themes"),
                                            (OptionsTab::Play, "Playback"),
                                            (OptionsTab::MidiImport, "MIDI Import"),
                                            (OptionsTab::Songs, "Songs"),
                                        ],
                                        tab,
                                    );

                                    modern_body(ui, 14, 10, |ui| {
                                        let inner_w = left_w - DIALOG_PAD_2X;
                                        ui.set_width(inner_w);
                                        match tab {
                                            OptionsTab::General => {
                                                modern_section_header(
                                                    ui, &palette, "Help", None, false,
                                                );
                                                ui.horizontal(|ui| {
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        &format!(
                                                            "{}  Keyboard Shortcuts & Effects Guide...",
                                                            icon::QUESTION
                                                        ),
                                                    )
                                                    .clicked()
                                                    {
                                                        open_help_shortcuts = true;
                                                    }
                                                    #[cfg(not(target_os = "macos"))]
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        &format!(
                                                            "{}  Rabit User Manual",
                                                            icon::BOOK_OPEN
                                                        ),
                                                    )
                                                    .on_hover_text(
                                                        "Open the embedded HTML User Manual in your default web browser",
                                                    )
                                                    .clicked()
                                                    {
                                                        if let Err(err) = crate::open_user_guide() {
                                                            next_error = Some(err);
                                                        }
                                                    }
                                                    #[cfg(target_os = "macos")]
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        &format!(
                                                            "{}  Downstroke User Guide",
                                                            icon::BOOK_OPEN
                                                        ),
                                                    )
                                                    .on_hover_text(
                                                        "Open the User Guide in your default web browser",
                                                    )
                                                    .clicked()
                                                    {
                                                        super::mac_menu::open_user_guide();
                                                    }
                                                });

                                                modern_section_header(
                                                    ui,
                                                    &palette,
                                                    "Behavior & Display",
                                                    None,
                                                    true,
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.scroll_bar_at_a_time,
                                                    "Scroll a bar at a time",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.mouse_wheel_vertical,
                                                    "Mouse wheel scrolls vertically instead of horizontally",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.draw_numbers_transparently,
                                                    "Draw fret numbers transparently over staff lines",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.always_keep_tuning_visible,
                                                    "Always keep tuning gutter visible",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.hide_cursor_while_playing,
                                                    "Hide editing cursor during playback",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.highlight_notes_during_playback,
                                                    "Highlight played notes during playback",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.display_moving_bar_during_playback,
                                                    "Display moving playhead bar during playback",
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.rewind_on_stop,
                                                    "Rewind cursor when stopping playback",
                                                );

                                                #[cfg(not(target_os = "macos"))]
                                                {
                                                ui.add_space(2.0);
                                                form_label(ui, &palette, "Display Toolbar as:");
                                                ui.horizontal(|ui| {
                                                    ui.radio_value(
                                                        &mut draft.modern_toolbar,
                                                        false,
                                                        "Original TabIt",
                                                    );
                                                    ui.add_space(10.0);
                                                    ui.add_enabled_ui(!draft.modern_toolbar, |ui| {
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.display_toolbar_labels,
                                                            "With icon labels",
                                                        );
                                                    });
                                                });
                                                ui.radio_value(
                                                    &mut draft.modern_toolbar,
                                                    true,
                                                    "Modern Rabit",
                                                );
                                                }
                                                #[cfg(target_os = "macos")]
                                                {
                                                    modern_checkbox(
                                                        ui,
                                                        &palette,
                                                        &mut draft.display_toolbar_labels,
                                                        "Display toolbar icon labels",
                                                    );
                                                    modern_checkbox(
                                                        ui,
                                                        &palette,
                                                        &mut draft.show_window_menus,
                                                        "Show menus in a strip below the title bar",
                                                    );
                                                }

                                                modern_section_header(
                                                    ui, &palette, "Diagnostics", None, true,
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.debug,
                                                    "Debug mode: dump .tbt binary diagnostics to debug/ on Open & Save",
                                                );
                                            }
                                            OptionsTab::Colors => {
                                                ui.horizontal(|ui| {
                                                    form_label(ui, &palette, "Theme:");
                                                    modern_combo(
                                                        ui,
                                                        &palette,
                                                        "opt_theme_sel",
                                                        px(190.0),
                                                        draft.active_theme_name.clone(),
                                                        |ui| {
                                                            for t in &draft.themes {
                                                                ui.selectable_value(
                                                                    &mut draft.active_theme_name,
                                                                    t.name.clone(),
                                                                    &t.name,
                                                                );
                                                            }
                                                        },
                                                    );
                                                    let is_builtin = draft
                                                        .themes
                                                        .iter()
                                                        .find(|t| t.name == draft.active_theme_name)
                                                        .is_none_or(|t| t.built_in);
                                                    if is_builtin {
                                                        if modern_secondary_button(
                                                            ui,
                                                            &palette,
                                                            "Reset Built-in",
                                                        )
                                                        .clicked()
                                                        {
                                                            if let Some(factory) = builtin_themes()
                                                                .into_iter()
                                                                .find(|bt| {
                                                                    bt.name
                                                                        == draft.active_theme_name
                                                                })
                                                            {
                                                                if let Some(cur) = draft
                                                                    .themes
                                                                    .iter_mut()
                                                                    .find(|t| {
                                                                        t.name
                                                                            == draft
                                                                                .active_theme_name
                                                                    })
                                                                {
                                                                    *cur = factory;
                                                                }
                                                            }
                                                        }
                                                    } else if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        "Delete Theme",
                                                    )
                                                    .clicked()
                                                    {
                                                        let del = draft.active_theme_name.clone();
                                                        draft.themes.retain(|t| t.name != del);
                                                        draft.active_theme_name =
                                                            crate::theme::DEFAULT_THEME_NAME.to_string();
                                                    }
                                                });
                                                ui.horizontal(|ui| {
                                                    modern_text_input(
                                                        ui,
                                                        &palette,
                                                        new_theme_name,
                                                        px(230.0),
                                                        "New custom theme name...",
                                                    );
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        "Create Custom Copy",
                                                    )
                                                    .clicked()
                                                    {
                                                        let name = if new_theme_name
                                                            .trim()
                                                            .is_empty()
                                                        {
                                                            format!(
                                                                "Custom {}",
                                                                draft.themes.len() + 1
                                                            )
                                                        } else {
                                                            new_theme_name.trim().to_string()
                                                        };
                                                        let base = draft
                                                            .active_theme()
                                                            .cloned()
                                                            .unwrap_or_else(|| {
                                                                builtin_themes().remove(0)
                                                            });
                                                        if let Some(existing) = draft
                                                            .themes
                                                            .iter_mut()
                                                            .find(|t| t.name == name)
                                                        {
                                                            existing.colors = base.colors;
                                                            existing.font_normal_size =
                                                                base.font_normal_size;
                                                            existing.font_small_size =
                                                                base.font_small_size;
                                                            existing.horizontal_padding =
                                                                base.horizontal_padding;
                                                            existing.draw_track_effect_box =
                                                                base.draw_track_effect_box;
                                                            existing.show_subdivision_lines =
                                                                base.show_subdivision_lines;
                                                            existing.built_in = false;
                                                        } else {
                                                            draft.themes.push(Theme {
                                                                name: name.clone(),
                                                                built_in: false,
                                                                colors: base.colors,
                                                                font_normal_size: base
                                                                    .font_normal_size,
                                                                font_small_size: base
                                                                    .font_small_size,
                                                                horizontal_padding: base
                                                                    .horizontal_padding,
                                                                draw_track_effect_box: base
                                                                    .draw_track_effect_box,
                                                                show_subdivision_lines: base
                                                                    .show_subdivision_lines,
                                                            });
                                                        }
                                                        draft.active_theme_name = name;
                                                        new_theme_name.clear();
                                                    }
                                                });

                                                ui.label(
                                                    egui::RichText::new(
                                                        if cfg!(target_os = "macos") {
                                                            "Themes (colors, fonts, padding) save individually to ~/Library/Application Support/Downstroke/themes/."
                                                        } else {
                                                            "Themes (colors, fonts, padding) save individually to %APPDATA%\\rabit\\themes\\."
                                                        },
                                                    )
                                                    .size(fs(10.5))
                                                    .color(palette.text_muted),
                                                );
                                                let (div_r, _) = ui.allocate_exact_size(
                                                    egui::Vec2::new(inner_w, 1.0),
                                                    egui::Sense::hover(),
                                                );
                                                ui.painter().line_segment(
                                                    [div_r.left_center(), div_r.right_center()],
                                                    egui::Stroke::new(
                                                        1.0_f32,
                                                        palette.border_subtle,
                                                    ),
                                                );

                                                if let Some(active) = draft
                                                    .themes
                                                    .iter_mut()
                                                    .find(|t| t.name == draft.active_theme_name)
                                                {
                                                    ui.horizontal_top(|ui| {
                                                        // Color Swatches
                                                        let colors_resp = ui
                                                            .vertical(|ui| {
                                                                ui.set_width(px(256.0));
                                                                let c = &mut active.colors;
                                                                egui::Grid::new("color_pickers")
                                                                    .num_columns(2)
                                                                    .spacing([8.0, 3.0])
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
                                                            })
                                                            .response;

                                                        ui.add_space(16.0);

                                                        // Fonts & Horizontal Spacing saved inside this Theme
                                                        let fonts_resp = ui
                                                            .vertical(|ui| {
                                                                ui.set_width(px(236.0));
                                                                modern_section_header(
                                                                    ui,
                                                                    &palette,
                                                                    "Fonts & Spacing",
                                                                    None,
                                                                    false,
                                                                );
                                                                form_label(
                                                                    ui,
                                                                    &palette,
                                                                    "Normal Tab Font Size:",
                                                                );
                                                                ui.horizontal(|ui| {
                                                                    modern_slider_f32(
                                                                        ui,
                                                                        &palette,
                                                                        &mut active.font_normal_size,
                                                                        9.0,
                                                                        20.0,
                                                                        0.5,
                                                                        px(168.0),
                                                                    );
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            format!(
                                                                                "{:.1} px",
                                                                                active
                                                                                    .font_normal_size
                                                                            ),
                                                                        )
                                                                        .size(fs(11.5))
                                                                        .color(palette.text_muted),
                                                                    );
                                                                });
                                                                form_label(
                                                                    ui,
                                                                    &palette,
                                                                    "Small / Ruler / Effect Font:",
                                                                );
                                                                ui.horizontal(|ui| {
                                                                    modern_slider_f32(
                                                                        ui,
                                                                        &palette,
                                                                        &mut active.font_small_size,
                                                                        8.0,
                                                                        16.0,
                                                                        0.5,
                                                                        px(168.0),
                                                                    );
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            format!(
                                                                                "{:.1} px",
                                                                                active
                                                                                    .font_small_size
                                                                            ),
                                                                        )
                                                                        .size(fs(11.5))
                                                                        .color(palette.text_muted),
                                                                    );
                                                                });
                                                                form_label(
                                                                    ui,
                                                                    &palette,
                                                                    "Horizontal Padding:",
                                                                );
                                                                ui.horizontal(|ui| {
                                                                    modern_slider_f32(
                                                                        ui,
                                                                        &palette,
                                                                        &mut active
                                                                            .horizontal_padding,
                                                                        0.0,
                                                                        20.0,
                                                                        0.5,
                                                                        px(168.0),
                                                                    );
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            format!(
                                                                                "{:.1} px",
                                                                                active
                                                                                    .horizontal_padding
                                                                            ),
                                                                        )
                                                                        .size(fs(11.5))
                                                                        .color(palette.text_muted),
                                                                    );
                                                                });
                                                                ui.add_space(4.0);
                                                                if modern_secondary_button(
                                                                    ui,
                                                                    &palette,
                                                                    "Reset Fonts & Padding",
                                                                )
                                                                .clicked()
                                                                {
                                                                    active.font_normal_size = 13.0;
                                                                    active.font_small_size = 10.5;
                                                                    active.horizontal_padding = 4.5;
                                                                }
                                                                ui.add_space(6.0);
                                                                modern_section_header(
                                                                    ui,
                                                                    &palette,
                                                                    "Grid & Effects Display",
                                                                    None,
                                                                    true,
                                                                );
                                                                modern_checkbox(
                                                                    ui,
                                                                    &palette,
                                                                    &mut active
                                                                        .show_subdivision_lines,
                                                                    "Show beat subdivision lines",
                                                                );
                                                                modern_checkbox(
                                                                    ui,
                                                                    &palette,
                                                                    &mut active
                                                                        .draw_track_effect_box,
                                                                    "Draw a box around track effects",
                                                                );
                                                            })
                                                            .response;

                                                        let inner_div_x = (colors_resp.rect.right()
                                                            + fonts_resp.rect.left())
                                                            * 0.5;
                                                        let c_top = colors_resp
                                                            .rect
                                                            .top()
                                                            .min(fonts_resp.rect.top());
                                                        let c_bot = colors_resp
                                                            .rect
                                                            .bottom()
                                                            .max(fonts_resp.rect.bottom());
                                                        ui.painter().vline(
                                                            inner_div_x,
                                                            c_top..=c_bot,
                                                            egui::Stroke::new(
                                                                1.0_f32,
                                                                palette.border_subtle,
                                                            ),
                                                        );
                                                    });
                                                }
                                            }
                                            OptionsTab::Play => {
                                                #[cfg(not(target_os = "macos"))]
                                                {
                                                let ports = MidiEngine::list_outputs();
                                                let direct_link_live = probe_rsynth_pipe();

                                                modern_section_header(
                                                    ui, &palette, "MIDI", None, false,
                                                );
                                                ui.horizontal(|ui| {
                                                    form_label(
                                                        ui,
                                                        &palette,
                                                        "MIDI Output Device:",
                                                    );
                                                    let sel_lbl =
                                                        if draft.preferred_midi_port.is_empty() {
                                                            "(Auto — Default System MIDI)"
                                                                .to_string()
                                                        } else {
                                                            draft.preferred_midi_port.clone()
                                                        };
                                                    modern_combo(
                                                        ui,
                                                        &palette,
                                                        "opt_midi_port",
                                                        px(230.0),
                                                        sel_lbl,
                                                        |ui| {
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
                                                        },
                                                    );
                                                    if direct_link_live {
                                                        ui.colored_label(
                                                            egui::Color32::from_rgb(56, 217, 192),
                                                            format!(
                                                                "{} rSynth detected",
                                                                icon::CHECK_CIRCLE
                                                            ),
                                                        );
                                                    }
                                                });
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.enable_bank_selection,
                                                    "Enable bank selection",
                                                );
                                                ui.horizontal(|ui| {
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        "Connect / Test",
                                                    )
                                                    .clicked()
                                                    {
                                                        match midi
                                                            .open_port(&draft.preferred_midi_port)
                                                        {
                                                            Ok(name) => {
                                                                editor.status_notice = Some(
                                                                    format!("Connected MIDI: {name}"),
                                                                )
                                                            }
                                                            Err(e) => {
                                                                editor.status_notice = Some(e)
                                                            }
                                                        }
                                                    }
                                                    if modern_secondary_button(
                                                        ui,
                                                        &palette,
                                                        "Refresh Devices",
                                                    )
                                                    .clicked()
                                                    {
                                                        editor.status_notice = Some(
                                                            if probe_rsynth_pipe() {
                                                                "Detected rSynth (Direct Link) pipe."
                                                                    .to_string()
                                                            } else {
                                                                "Refreshed MIDI output devices."
                                                                    .to_string()
                                                            },
                                                        );
                                                    }
                                                });
                                                if !direct_link_live
                                                    && draft.preferred_midi_port
                                                        == RSYNTH_PIPE_PORT_NAME
                                                {
                                                    ui.colored_label(
                                                        egui::Color32::from_rgb(245, 158, 11),
                                                        "rSynth (Direct Link) selected — launch rSynth to connect.",
                                                    );
                                                }
                                                }
                                                #[cfg(target_os = "macos")]
                                                {
                                                    let ports = MidiEngine::list_outputs();
                                                    let auto_label =
                                                        format!("Automatic — {BUILTIN_SYNTH_PORT_NAME} (built-in)");
                                                    modern_section_header(ui, &palette, "MIDI", None, false);
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, &palette, "MIDI Output Device:");
                                                        let sel_lbl = if draft.preferred_midi_port.is_empty() {
                                                            auto_label.clone()
                                                        } else {
                                                            draft.preferred_midi_port.clone()
                                                        };
                                                        modern_combo(ui, &palette, "opt_midi_port", px(260.0), sel_lbl, |ui| {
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
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new("Choose a CoreMIDI destination (IAC Driver, a hardware port or a software instrument) to play through another synth.")
                                                                .small()
                                                                .color(palette.text_muted),
                                                        )
                                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                                    );
                                                    modern_checkbox(
                                                        ui,
                                                        &palette,
                                                        &mut draft.enable_bank_selection,
                                                        "Enable bank selection",
                                                    );
                                                    ui.horizontal(|ui| {
                                                        if modern_secondary_button(ui, &palette, "Connect / Test").clicked() {
                                                            match midi.open_port(&draft.preferred_midi_port) {
                                                                Ok(name) => {
                                                                    editor.status_notice = Some(format!("Connected MIDI: {name}"))
                                                                }
                                                                Err(e) => editor.status_notice = Some(e),
                                                            }
                                                        }
                                                        if modern_secondary_button(ui, &palette, "Refresh Devices").clicked() {
                                                            editor.status_notice =
                                                                Some("Refreshed MIDI output devices.".to_string());
                                                        }
                                                    });
                                                    if !draft.preferred_midi_port.is_empty()
                                                        && !ports.iter().any(|p| p.name == draft.preferred_midi_port)
                                                    {
                                                        ui.colored_label(
                                                            egui::Color32::from_rgb(245, 158, 11),
                                                            format!("'{}' is not currently connected.", draft.preferred_midi_port),
                                                        );
                                                    }
                                                }

                                                modern_section_header(
                                                    ui,
                                                    &palette,
                                                    "Metronome",
                                                    None,
                                                    true,
                                                );
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut draft.metronome_enabled,
                                                    "Enable metronome during playback",
                                                );
                                                egui::Grid::new("opt_metro_grid")
                                                    .num_columns(2)
                                                    .spacing([12.0, 6.0])
                                                    .show(ui, |ui| {
                                                        form_label(
                                                            ui,
                                                            &palette,
                                                            "Metronome Volume:",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            modern_slider_u8(
                                                                ui,
                                                                &palette,
                                                                &mut draft.metronome_volume,
                                                                0,
                                                                127,
                                                                px(170.0),
                                                            );
                                                            modern_number_box(
                                                                ui,
                                                                &palette,
                                                                &mut draft.metronome_volume,
                                                                0..=127,
                                                                px(56.0),
                                                            );
                                                        });
                                                        ui.end_row();

                                                        ui.label("");
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.accent_first_beat,
                                                            "Accent first beat of bar",
                                                        );
                                                        ui.end_row();

                                                        form_label(
                                                            ui,
                                                            &palette,
                                                            "Metronome Drum:",
                                                        );
                                                        let drum_lbl = GM_DRUM_KEYS
                                                            .iter()
                                                            .find(|&&(k, _)| {
                                                                k == draft.metronome_drum
                                                            })
                                                            .map_or_else(
                                                                || {
                                                                    format!(
                                                                        "{} - Drum",
                                                                        draft.metronome_drum
                                                                    )
                                                                },
                                                                |&(k, n)| format!("{k} - {n}"),
                                                            );
                                                        let drum_items: Vec<(u8, String)> =
                                                            GM_DRUM_KEYS
                                                                .iter()
                                                                .map(|&(k, name)| {
                                                                    (k, format!("{k} - {name}"))
                                                                })
                                                                .collect();
                                                        modern_searchable_combo(
                                                            ui,
                                                            &palette,
                                                            "opt_metro_drum",
                                                            px(234.0),
                                                            drum_lbl,
                                                            &mut draft.metronome_drum,
                                                            &drum_items,
                                                        );
                                                        ui.end_row();

                                                        form_label(
                                                            ui,
                                                            &palette,
                                                            "Preview Note Duration:",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            let mut dur_f =
                                                                draft.preview_note_duration_ms as f64;
                                                            if modern_slider_f64(
                                                                ui,
                                                                &palette,
                                                                &mut dur_f,
                                                                100.0,
                                                                5000.0,
                                                                px(140.0),
                                                            )
                                                            .changed()
                                                            {
                                                                let snapped =
                                                                    ((dur_f / 10.0).round() * 10.0)
                                                                        .clamp(100.0, 5000.0);
                                                                draft.preview_note_duration_ms =
                                                                    snapped as u16;
                                                            }
                                                            modern_number_box(
                                                                ui,
                                                                &palette,
                                                                &mut draft.preview_note_duration_ms,
                                                                100..=5000,
                                                                px(62.0),
                                                            );
                                                            ui.label(
                                                                egui::RichText::new("ms")
                                                                    .size(fs(11.5))
                                                                    .color(palette.text_muted),
                                                            );
                                                        })
                                                        .response
                                                        .on_hover_text(
                                                            "How long preview notes ring while editing. Raise this for slow-attack instruments like strings or pads.",
                                                        );
                                                        ui.end_row();
                                                    });
                                            }
                                            OptionsTab::MidiImport => {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(
                                                            "MIDI stores only note pitches and timing—these options control tuning selection, quantization, note preservation, and optional guitar fingering.",
                                                        )
                                                        .size(fs(11.0))
                                                        .color(palette.text_muted),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                                );
                                                ui.add_space(2.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new("Documentation:")
                                                            .size(fs(11.0))
                                                            .color(palette.text_muted),
                                                    );
                                                    ui.hyperlink_to(
                                                        egui::RichText::new(
                                                            "Rabit's MIDI Importer (Wiki)",
                                                        )
                                                        .size(fs(11.0))
                                                        .color(palette.accent),
                                                        "https://github.com/Roph/Rabit/wiki/Rabit's-MIDI-Importer",
                                                    );
                                                });
                                                ui.add_space(4.0);

                                                let subtab_id = egui::Id::new("rabit_midi_import_subtab");
                                                let mut subtab = ui
                                                    .ctx()
                                                    .data(|d| d.get_temp::<MidiImportSubTab>(subtab_id))
                                                    .unwrap_or(MidiImportSubTab::GeneralTiming);

                                                modern_tabs(
                                                    ui,
                                                    &palette,
                                                    "rabit_midi_import_subtab_bar",
                                                    inner_w,
                                                    &[
                                                        (
                                                            MidiImportSubTab::GeneralTiming,
                                                            "General & Timing",
                                                        ),
                                                        (
                                                            MidiImportSubTab::GuitarFingering,
                                                            "Guitar & Fingering",
                                                        ),
                                                    ],
                                                    &mut subtab,
                                                );
                                                ui.ctx().data_mut(|d| d.insert_temp(subtab_id, subtab));
                                                ui.add_space(6.0);

                                                match subtab {
                                                    MidiImportSubTab::GeneralTiming => {
                                                        modern_section_header(
                                                            ui,
                                                            &palette,
                                                            "Strings & Tuning (New Song / New Track)",
                                                            None,
                                                            false,
                                                        );
                                                        ui.indent("midi_import_tuning_modes", |ui| {
                                                            ui.radio_value(
                                                                &mut draft.midi_import_tuning_mode,
                                                                MidiImportTuningMode::Standard,
                                                                "Standard Guitar/Bass",
                                                            );
                                                            ui.radio_value(
                                                                &mut draft.midi_import_tuning_mode,
                                                                MidiImportTuningMode::Smart,
                                                                "Smart (Guitar for fretted, Free-Form for wide-range/keys)",
                                                            );
                                                            ui.radio_value(
                                                                &mut draft.midi_import_tuning_mode,
                                                                MidiImportTuningMode::AlwaysFreeForm,
                                                                "Always Free-Form (range fit)",
                                                            );
                                                        });
                                                        ui.add_space(2.0);
                                                        ui.horizontal(|ui| {
                                                            form_label(
                                                                ui,
                                                                &palette,
                                                                "Saved custom tunings:",
                                                            );
                                                            let cur_lbl = match draft
                                                                .midi_import_user_tuning_mode
                                                            {
                                                                MidiImportUserTuningMode::Off => {
                                                                    "Ignore (built-in / Free-Form)"
                                                                }
                                                                MidiImportUserTuningMode::PreferZeroDrop => {
                                                                    "Prefer before Free-Form (zero drops)"
                                                                }
                                                                MidiImportUserTuningMode::RequireBestFit => {
                                                                    "Require best fit over Free-Form"
                                                                }
                                                            };
                                                            modern_combo(
                                                                ui,
                                                                &palette,
                                                                "opt_midi_user_tuning_mode",
                                                                px(255.0),
                                                                cur_lbl,
                                                                |ui| {
                                                                    ui.selectable_value(
                                                                        &mut draft.midi_import_user_tuning_mode,
                                                                        MidiImportUserTuningMode::Off,
                                                                        "Ignore (built-in / Free-Form)",
                                                                    );
                                                                    ui.selectable_value(
                                                                        &mut draft.midi_import_user_tuning_mode,
                                                                        MidiImportUserTuningMode::PreferZeroDrop,
                                                                        "Prefer before Free-Form (zero drops)",
                                                                    );
                                                                    ui.selectable_value(
                                                                        &mut draft.midi_import_user_tuning_mode,
                                                                        MidiImportUserTuningMode::RequireBestFit,
                                                                        "Require best fit over Free-Form",
                                                                    );
                                                                },
                                                            );
                                                        });
                                                        draft.midi_import_try_user_tunings = draft
                                                            .midi_import_user_tuning_mode
                                                            != MidiImportUserTuningMode::Off;

                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_freeform_8strings,
                                                            "Use 8 strings for Free-Form & drums",
                                                        )
                                                        .on_hover_text(
                                                            "Uses 8-string Guitar8 for Free-Form tracks and 8 rows for drums instead of 7.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_octave_shift,
                                                            "Auto-shift octave (±12/±24) when fretted range fits",
                                                        )
                                                        .on_hover_text(
                                                            "Shifts out-of-range plucked tracks by whole octaves before falling back to Free-Form.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_collision_fallback,
                                                            "Rescue colliding notes (free string or next space)",
                                                        )
                                                        .on_hover_text(
                                                            "Moves notes that land on an occupied string/space onto another open string slot or an adjacent space.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_split_and_consolidate,
                                                            "Combine Ch 10 drums, split >7/8-voice chords & merge >16 tracks",
                                                        )
                                                        .on_hover_text(
                                                            "Combines multiple Ch 10 percussion tracks into 1 drum kit when hits fit, spills >7/8-voice chords onto an overflow track, and merges compatible voices when a MIDI exceeds 16 tracks.",
                                                        );

                                                        modern_section_header(
                                                            ui,
                                                            &palette,
                                                            "Rhythm, Timing & Dynamics (All Imports)",
                                                            None,
                                                            true,
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_detect_atrs,
                                                            "Attempt to detect alternate time regions (triplets, 32nds)",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.add_space(22.0);
                                                            ui.add_enabled_ui(
                                                                draft.midi_import_detect_atrs,
                                                                |ui| {
                                                                    modern_checkbox(
                                                                        ui,
                                                                        &palette,
                                                                        &mut draft.midi_import_smart_rhythm_dp,
                                                                        "Bar-level DP quantizer (sextuplets, 6/8, phase align)",
                                                                    )
                                                                    .on_hover_text(
                                                                        "Global pickup-beat phase alignment + dynamic programming across bars for triplets, quintuplets, sextuplets, septuplets, and compound 6/8 feels.",
                                                                    );
                                                                },
                                                            );
                                                        });
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_cluster_strums,
                                                            "Cluster micro-timed notes & strum rolls into chords",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_sustain_pedal,
                                                            "Extend held note durations with Sustain Pedal (CC 64)",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_place_stops,
                                                            "Attempt to match MIDI note duration with stops (*)",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.add_space(22.0);
                                                            ui.add_enabled_ui(
                                                                draft.midi_import_place_stops,
                                                                |ui| {
                                                                    modern_checkbox(
                                                                        ui,
                                                                        &palette,
                                                                        &mut draft
                                                                            .midi_import_skip_close_stops,
                                                                        "Skip stops if next note is within",
                                                                    );
                                                                    let gap_enabled = draft
                                                                        .midi_import_place_stops
                                                                        && draft
                                                                            .midi_import_skip_close_stops;
                                                                    ui.add_enabled_ui(gap_enabled, |ui| {
                                                                        modern_combo(
                                                                            ui,
                                                                            &palette,
                                                                            "opt_midi_stop_gap",
                                                                            px(46.0),
                                                                            format!(
                                                                                "{}",
                                                                                draft
                                                                                    .midi_import_stop_gap_spaces
                                                                            ),
                                                                            |ui| {
                                                                                for v in 1u8..=3u8 {
                                                                                    ui.selectable_value(
                                                                                        &mut draft
                                                                                            .midi_import_stop_gap_spaces,
                                                                                        v,
                                                                                        format!("{v}"),
                                                                                    );
                                                                                }
                                                                            },
                                                                        );
                                                                    });
                                                                    ui.label(
                                                                        egui::RichText::new("spaces")
                                                                            .size(fs(12.0))
                                                                            .color(palette.text),
                                                                    );
                                                                },
                                                            );
                                                        });
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_soft_velocity,
                                                            "Mark low-velocity ghost/quiet notes with Soft '('",
                                                        );
                                                    }
                                                    MidiImportSubTab::GuitarFingering => {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(
                                                                    "Fretboard ergonomics and guitar articulations activate automatically on plucked instruments & guitar-like tunings. Non-guitar tracks (Piano, Synth, Strings, Drums, and wide custom tunings) automatically bypass them so notes stay unclipped.",
                                                                )
                                                                .size(fs(11.0))
                                                                .color(palette.text_muted),
                                                            )
                                                            .wrap_mode(egui::TextWrapMode::Wrap),
                                                        );

                                                        modern_section_header(
                                                            ui,
                                                            &palette,
                                                            "Fretboard Solver",
                                                            None,
                                                            true,
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_sustain_aware_strings,
                                                            "Sustain-aware string choice (avoid choking ringing notes)",
                                                        )
                                                        .on_hover_text(
                                                            "Prefers strings that are not still ringing an earlier overlapping note.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_time_weighted_shifts,
                                                            "Time-weighted hand shifts & open-string continuity",
                                                        )
                                                        .on_hover_text(
                                                            "Penalizes wide fret jumps more heavily during fast notes and preserves virtual hand position across open strings.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_ergonomic_stretch,
                                                            "Ergonomic stretch limits, 4-finger chords & barre checks",
                                                        )
                                                        .on_hover_text(
                                                            "Accounts for wider spacing at low frets and flags shapes requiring >4 fingers without a valid barre.",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_minimize_string_skips,
                                                            "Minimize string skips in melodic runs",
                                                        );

                                                        modern_section_header(
                                                            ui,
                                                            &palette,
                                                            "Articulations & Track Ringing",
                                                            None,
                                                            true,
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_detect_non_ringing,
                                                            "Detect non-ringing track (disable Let Notes Ring)",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.add_space(22.0);
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    "e.g. tight bass lines where each new note stops previous ones",
                                                                )
                                                                .size(fs(10.5))
                                                                .color(palette.text_muted),
                                                            );
                                                        });
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_detect_muted_strings,
                                                            "Attempt to detect muted (x) strings",
                                                        );
                                                        ui.horizontal(|ui| {
                                                            ui.add_space(22.0);
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    "May interfere with genuine staccato notes",
                                                                )
                                                                .size(fs(10.5))
                                                                .color(palette.text_muted),
                                                            );
                                                        });
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft.midi_import_infer_strums,
                                                            "Infer Down (D) / Up (U) strum strokes from chord onset order",
                                                        );
                                                        modern_checkbox(
                                                            ui,
                                                            &palette,
                                                            &mut draft
                                                                .midi_import_infer_guitar_articulations,
                                                            "Infer PitchBend (~ / b) & legato (h, p, /, \\)",
                                                        )
                                                        .on_hover_text(
                                                            "Converts vibrato/bends to ~ or b effects (suppressing raw PitchBend FX on those ticks) and overlapping step/slide transitions to h, p, /, or \\.",
                                                        );
                                                    }
                                                }
                                            }
                                            OptionsTab::Songs => {
                                                modern_section_header(
                                                    ui,
                                                    &palette,
                                                    "TabIt Compatibility & Community Tabs",
                                                    None,
                                                    false,
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        if cfg!(target_os = "macos") { "Downstroke is fully compatible with TabIt (.tbt) tablature files. You can download tens of thousands of .tbt songs shared by other musicians at:" } else { "Rabit is fully compatible with TabIt (.tbt) tablature files. You can download tens of thousands of .tbt songs shared by other musicians at:" },
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                                );
                                                ui.hyperlink("https://tabarea.net/");

                                                modern_section_header(
                                                    ui,
                                                    &palette,
                                                    "Sample Songs",
                                                    None,
                                                    true,
                                                );
                                                let samples = crate::embedded_songs::EMBEDDED_TBTS;
                                                if samples.is_empty() {
                                                    ui.label(
                                                        egui::RichText::new(
                                                            "No bundled .tbt files were found in assets/tbt at build time.",
                                                        )
                                                        .color(palette.text_muted),
                                                    );
                                                } else {
                                                    egui::Frame::new()
                                                        .fill(palette.input_bg)
                                                        .stroke(egui::Stroke::new(
                                                            1.0_f32,
                                                            palette.border,
                                                        ))
                                                        .corner_radius(egui::CornerRadius::same(4))
                                                        .inner_margin(egui::Margin::same(6))
                                                        .show(ui, |ui| {
                                                            egui::ScrollArea::vertical()
                                                                .id_salt("opt_sample_songs_scroll")
                                                                .max_height(px(240.0))
                                                                .min_scrolled_height(240.0)
                                                                .auto_shrink([false, true])
                                                                .show(ui, |ui| {
                                                                    ui.set_min_width(
                                                                        ui.available_width(),
                                                                    );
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
                                                                                DialogAction::OpenEmbeddedSong(
                                                                                    idx,
                                                                                );
                                                                            close = true;
                                                                        }
                                                                    }
                                                                });
                                                        });
                                                }
                                            }
                                        }
                                    });
                                })
                            .response;

                        pane_top_y = left_resp.rect.top();
                        left_bottom_y = left_resp.rect.bottom();

                        // Right Pane: About Rabit (with bottom-aligned credits)
                        let right_resp = ui
                            .vertical(|ui| {
                                    ui.set_width(right_w);
                                    egui::Frame::new()
                                        .inner_margin(egui::Margin::symmetric(14, 14))
                                        .show(ui, |ui| {
                                            ui.set_width((right_w - DIALOG_PAD_2X).max(160.0));
                                            ui.spacing_mut().item_spacing = egui::Vec2::new(6.0, 4.0);
                                            #[cfg(not(target_os = "macos"))]
                                            {
                                            let pane_top = ui.cursor().top();
                                            ui.vertical_centered(|ui| {
                                                if let Some(tex) = logo_tex {
                                                    logo_anim.ensure_loaded(ctx);
                                                    let logo_w = 160.0_f32;
                                                    let aspect = tex.aspect_ratio().max(0.25);
                                                    let logo_size =
                                                        egui::Vec2::new(logo_w, logo_w / aspect);
                                                    let (img_r, img_resp) = ui.allocate_exact_size(
                                                        logo_size,
                                                        egui::Sense::click(),
                                                    );
                                                    let active_tex = logo_anim
                                                        .update_and_texture(ctx, img_resp.hovered())
                                                        .unwrap_or(tex);
                                                    ui.painter().image(
                                                        active_tex.id(),
                                                        img_r,
                                                        egui::Rect::from_min_max(
                                                            egui::Pos2::ZERO,
                                                            egui::Pos2::new(1.0, 1.0),
                                                        ),
                                                        egui::Color32::WHITE,
                                                    );
                                                    if img_resp.hovered() {
                                                        ctx.set_cursor_icon(
                                                            egui::CursorIcon::PointingHand,
                                                        );
                                                    }
                                                    if img_resp
                                                        .on_hover_text("https://roph.eu")
                                                        .clicked()
                                                    {
                                                        ctx.open_url(egui::OpenUrl::new_tab(
                                                            "https://roph.eu",
                                                        ));
                                                    }
                                                }
                                                ui.add_space(6.0);
                                                let title_resp = ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(format!(
                                                                "Rabit {}",
                                                                env!("CARGO_PKG_VERSION")
                                                            ))
                                                            .size(fs(18.0))
                                                            .strong()
                                                            .color(palette.text),
                                                        )
                                                        .sense(egui::Sense::click()),
                                                    )
                                                    .on_hover_text("https://roph.eu");
                                                if title_resp.hovered() {
                                                    ctx.set_cursor_icon(
                                                        egui::CursorIcon::PointingHand,
                                                    );
                                                }
                                                if title_resp.clicked() {
                                                    ctx.open_url(egui::OpenUrl::new_tab(
                                                        "https://roph.eu",
                                                    ));
                                                }

                                                ui.add_space(8.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 0.0;
                                                    ui.label(
                                                        "A native desktop tablature editing suite, both created in homage to and extending in features beyond the beloved ",
                                                    );
                                                    ui.hyperlink_to(
                                                        "TabIt",
                                                        "https://www.tabit.net/",
                                                    );
                                                    ui.label(".");
                                                });
                                            });

                                            let intro_end_y = ui.cursor().top();
                                            let target_h = (left_resp.rect.height() - 28.0)
                                                .max(340.0);
                                            let footer_h_id =
                                                egui::Id::new("rabit_options_about_footer_h");
                                            let est_footer_h = ui
                                                .ctx()
                                                .data(|d| d.get_temp::<f32>(footer_h_id))
                                                .unwrap_or(68.0);
                                            let target_footer_top = pane_top
                                                + (target_h - est_footer_h)
                                                    .max(intro_end_y - pane_top + 16.0);
                                            ui.add_space(
                                                (target_footer_top - intro_end_y).max(16.0),
                                            );

                                            let footer_resp = ui.vertical_centered(|ui| {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 0.0;
                                                    ui.label(
                                                        "Get new versions, source code and help at ",
                                                    );
                                                    ui.hyperlink_to(
                                                        "GitHub",
                                                        "https://github.com/Roph/Rabit",
                                                    );
                                                    ui.label(".");
                                                });
                                                ui.add_space(6.0);
                                                ui.label(
                                                    egui::RichText::new(
                                                        "Written with Gemini, in Rust",
                                                    )
                                                    .italics()
                                                    .size(fs(11.0))
                                                    .color(palette.text_muted),
                                                );
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 0.0;
                                                    ui.label(
                                                        egui::RichText::new(
                                                            ".tbt support thanks to ",
                                                        )
                                                        .italics()
                                                        .size(fs(11.0))
                                                        .color(palette.text_muted),
                                                    );
                                                    ui.hyperlink_to(
                                                        egui::RichText::new("Brenton Bostick")
                                                            .italics()
                                                            .size(fs(11.0)),
                                                        "https://github.com/bostick/tabit-file-format",
                                                    );
                                                    ui.label(
                                                        egui::RichText::new("'s research.")
                                                            .italics()
                                                            .size(fs(11.0))
                                                            .color(palette.text_muted),
                                                    );
                                                });
                                            });
                                            let measured_footer_h =
                                                footer_resp.response.rect.height();
                                            ui.ctx().data_mut(|d| {
                                                d.insert_temp(footer_h_id, measured_footer_h)
                                            });
                                            }
                                            #[cfg(target_os = "macos")]
                                            ui.vertical_centered(|ui| {
                                                let _ = logo_anim;
                                                const REPO: &str = "https://github.com/heyitsbarish/Downstroke";
                                                if let Some(tex) = logo_tex {
                                                    let (img_r, img_resp) = ui.allocate_exact_size(
                                                        egui::Vec2::splat(96.0),
                                                        egui::Sense::click(),
                                                    );
                                                    ui.painter().image(
                                                        tex.id(),
                                                        img_r,
                                                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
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
                                                    .size(fs(18.0))
                                                    .strong()
                                                    .color(palette.text),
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
                                            });
                                        });
                                })
                            .response;

                        let div_x = left_resp.rect.right();
                        let p_bot = left_bottom_y.max(right_resp.rect.bottom());
                        ui.painter().vline(
                            div_x,
                            pane_top_y..=p_bot,
                            egui::Stroke::new(1.0_f32, palette.border_subtle),
                        );
                    });

                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Save").clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Apply").clicked() {
                            apply_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if save_clicked {
                commit_options_draft(ctx, draft, options, midi);
                close = true;
            } else if apply_clicked {
                commit_options_draft(ctx, draft, options, midi);
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::NewSong {
            spaces_per_bar,
            num_bars,
            tempo,
        } => {
            let mut create_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_new_song_win"),
                "New Song",
                300.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        egui::Grid::new("new_song_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                form_label(ui, &palette, "Spaces per bar:");
                                modern_number_box(ui, &palette, spaces_per_bar, 4..=64, px(84.0));
                                ui.end_row();
                                form_label(ui, &palette, "Number of bars:");
                                modern_number_box(ui, &palette, num_bars, 1..=256, px(84.0));
                                ui.end_row();
                                form_label(ui, &palette, "Initial tempo (BPM):");
                                modern_number_box(ui, &palette, tempo, 30..=500, px(84.0));
                                ui.end_row();
                            });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Create").clicked() {
                            create_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if create_clicked {
                dialog_action = DialogAction::CreateNewSong {
                    spaces_per_bar: *spaces_per_bar,
                    num_bars: *num_bars,
                    tempo: *tempo,
                };
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::MoveTracks => {
            let mut close_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_move_tracks_win"),
                "Move / Manage Tracks",
                420.0,
                |ui, win_w| {
                    let count = editor.song.tracks.len();
                    let mut action_move: Option<(usize, isize)> = None;
                    let mut action_del: Option<usize> = None;
                    let ch_map = editor.song.compute_midi_channel_map();
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        egui::ScrollArea::vertical()
                            .id_salt("move_tracks_scroll")
                            .max_height(px(340.0))
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                for i in 0..count {
                                    let tr = &editor.song.tracks[i];
                                    let is_ch10 = ch_map.get(i).copied() == Some(9);
                                    let emoji = track_instrument_emoji(tr, is_ch10);
                                    let name = track_instrument_name(tr, is_ch10);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Track {}: {emoji} {name}",
                                                i + 1
                                            ))
                                            .color(palette.text),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add_enabled(
                                                        count > 1,
                                                        egui::Button::new("Delete"),
                                                    )
                                                    .clicked()
                                                {
                                                    action_del = Some(i);
                                                }
                                                if ui
                                                    .add_enabled(
                                                        i + 1 < count,
                                                        egui::Button::new("Down"),
                                                    )
                                                    .clicked()
                                                {
                                                    action_move = Some((i, 1));
                                                }
                                                if ui
                                                    .add_enabled(i > 0, egui::Button::new("Up"))
                                                    .clicked()
                                                {
                                                    action_move = Some((i, -1));
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                    });
                    if let Some((idx, dir)) = action_move {
                        editor.move_track(idx, dir);
                    }
                    if let Some(idx) = action_del {
                        editor.delete_track(idx);
                    }
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_secondary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );
            if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::MergeTracks(state) => {
            let track_count = editor.song.tracks.len();
            if state.source_checked.len() != track_count {
                state.source_checked.resize(track_count, false);
            }
            if let MergeDestMode::Existing(di) = state.dest_mode {
                if di >= track_count {
                    state.dest_mode = MergeDestMode::Auto;
                }
            }
            let ch_map = editor.song.compute_midi_channel_map();
            let mut merge_clicked = false;
            let mut cancel_clicked = false;
            let mut open_custom_editor = false;

            let selected_sources: Vec<usize> = state
                .source_checked
                .iter()
                .enumerate()
                .filter_map(|(i, &c)| if c { Some(i) } else { None })
                .collect();

            let mut participating = selected_sources.clone();
            if let MergeDestMode::Existing(di) = state.dest_mode {
                if !participating.contains(&di) {
                    participating.push(di);
                }
            }
            let mixed_drum_error = participating.len() >= 2
                && participating.iter().any(|&i| {
                    editor.song.tracks[i].is_drum != editor.song.tracks[participating[0]].is_drum
                });
            let enough_sources = match state.dest_mode {
                MergeDestMode::Existing(di) => selected_sources.iter().any(|&i| i != di),
                _ => selected_sources.len() >= 2,
            };
            let first_is_drum = participating
                .first()
                .is_some_and(|&i| editor.song.tracks[i].is_drum);
            let custom_type_mismatch = matches!(state.dest_mode, MergeDestMode::NewCustom)
                && state
                    .custom_track
                    .as_ref()
                    .is_some_and(|ct| !participating.is_empty() && ct.is_drum != first_is_drum);
            let custom_missing =
                matches!(state.dest_mode, MergeDestMode::NewCustom) && state.custom_track.is_none();

            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_merge_tracks_win"),
                "Merge Tracks",
                520.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);

                        // Top dropdown: what to do with source tracks
                        ui.horizontal(|ui| {
                            form_label(ui, &palette, "Source tracks after merge:");
                            let action_label = match state.source_action {
                                MergeSourceAction::RemoveIfSuccessful => {
                                    "Remove source tracks (If successful)"
                                }
                                MergeSourceAction::Keep => "Keep source tracks",
                            };
                            egui::ComboBox::from_id_salt("merge_source_action_cb")
                                .width(px(270.0))
                                .selected_text(action_label)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut state.source_action,
                                        MergeSourceAction::RemoveIfSuccessful,
                                        "Remove source tracks (If successful)",
                                    );
                                    ui.selectable_value(
                                        &mut state.source_action,
                                        MergeSourceAction::Keep,
                                        "Keep source tracks",
                                    );
                                });
                        });
                        ui.add_space(6.0);

                        modern_section_header(ui, &palette, "Select Source Tracks", None, true);
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("merge_tracks_src_scroll")
                            .max_height(px(210.0))
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                for i in 0..track_count {
                                    let tr = &editor.song.tracks[i];
                                    let is_ch10 = ch_map.get(i).copied() == Some(9);
                                    let emoji = track_instrument_emoji(tr, is_ch10);
                                    let inst_name = track_instrument_name(tr, is_ch10);
                                    let str_lim = (tr.string_count as usize).clamp(1, 8);
                                    let note_cnt: usize = tr
                                        .spaces
                                        .iter()
                                        .map(|sp| {
                                            sp.notes[..str_lim]
                                                .iter()
                                                .filter(|&&n| n >= 0x80)
                                                .count()
                                        })
                                        .sum();
                                    let fx_cnt: usize = tr
                                        .track_effects
                                        .values()
                                        .map(|v| v.len())
                                        .sum::<usize>()
                                        + tr.ext_cc7.len()
                                        + tr.ext_cc11.len()
                                        + tr.ext_delay.len()
                                        + tr.ext_titles.len()
                                        + tr.ext_colors.len();
                                    let title_part = tr
                                        .ext_title
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .map(|s| format!(" \"{}\" ·", s.trim()))
                                        .unwrap_or_default();
                                    let label = format!(
                                        "Track {}: {emoji}{title_part} {inst_name} ({} str · {note_cnt} notes · {fx_cnt} FX)",
                                        i + 1,
                                        tr.string_count
                                    );
                                    modern_checkbox(
                                        ui,
                                        &palette,
                                        &mut state.source_checked[i],
                                        &label,
                                    );
                                }
                            });

                        ui.add_space(4.0);
                        modern_checkbox(
                            ui,
                            &palette,
                            &mut state.merge_fx,
                            "Also merge Track Effects (FX) from source tracks (otherwise notes only)",
                        );
                        ui.add_space(8.0);

                        modern_section_header(ui, &palette, "Destination Track", None, true);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            form_label(ui, &palette, "Destination:");
                            let dest_label = match state.dest_mode {
                                MergeDestMode::Auto => {
                                    "Auto-generated track (fit all notes)".to_string()
                                }
                                MergeDestMode::NewCustom => match &state.custom_track {
                                    Some(ct) => format!(
                                        "New custom track ({}, {} str, max fret {})",
                                        track_instrument_name(ct, ct.is_drum),
                                        ct.string_count,
                                        ct.highest_note
                                    ),
                                    None => {
                                        "New custom track (not configured yet)...".to_string()
                                    }
                                },
                                MergeDestMode::Existing(di) => {
                                    if let Some(tr) = editor.song.tracks.get(di) {
                                        let is_ch10 = ch_map.get(di).copied() == Some(9);
                                        format!(
                                            "Existing: Track {} ({} {})",
                                            di + 1,
                                            track_instrument_emoji(tr, is_ch10),
                                            track_instrument_name(tr, is_ch10)
                                        )
                                    } else {
                                        "Existing track".to_string()
                                    }
                                }
                            };
                            egui::ComboBox::from_id_salt("merge_dest_cb")
                                .width((inner_w - px(92.0)).max(180.0))
                                .selected_text(dest_label)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            state.dest_mode == MergeDestMode::Auto,
                                            "Auto-generated track (fit all notes)",
                                        )
                                        .clicked()
                                    {
                                        state.dest_mode = MergeDestMode::Auto;
                                    }
                                    if ui
                                        .selectable_label(
                                            state.dest_mode == MergeDestMode::NewCustom,
                                            "New custom track (configure strings/tuning)...",
                                        )
                                        .clicked()
                                    {
                                        state.dest_mode = MergeDestMode::NewCustom;
                                        if state.custom_track.is_none() {
                                            open_custom_editor = true;
                                        }
                                    }
                                    ui.separator();
                                    for i in 0..track_count {
                                        let tr = &editor.song.tracks[i];
                                        let is_ch10 = ch_map.get(i).copied() == Some(9);
                                        let txt = format!(
                                            "Existing: Track {} ({} {})",
                                            i + 1,
                                            track_instrument_emoji(tr, is_ch10),
                                            track_instrument_name(tr, is_ch10)
                                        );
                                        if ui
                                            .selectable_label(
                                                state.dest_mode == MergeDestMode::Existing(i),
                                                txt,
                                            )
                                            .clicked()
                                        {
                                            state.dest_mode = MergeDestMode::Existing(i);
                                        }
                                    }
                                });
                        });

                        if state.dest_mode == MergeDestMode::NewCustom {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if modern_secondary_button(
                                    ui,
                                    &palette,
                                    if state.custom_track.is_some() {
                                        "Edit Custom Track..."
                                    } else {
                                        "Configure Custom Track..."
                                    },
                                )
                                .clicked()
                                {
                                    open_custom_editor = true;
                                }
                            });
                        }

                        if let MergeDestMode::Existing(_) = state.dest_mode {
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(
                                    "Existing notes on the destination track will be preserved and re-mapped together with the source tracks.",
                                )
                                .size(fs(11.0))
                                .color(palette.text_muted),
                            );
                        }

                        if mixed_drum_error {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(
                                    "Cannot mix drum tracks (Ch 10) with pitched instrument tracks.",
                                )
                                .size(fs(11.0))
                                .color(egui::Color32::from_rgb(248, 113, 113)),
                            );
                        } else if custom_type_mismatch {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(
                                    "Custom destination track type (Drum vs. Pitched) must match the selected source tracks.",
                                )
                                .size(fs(11.0))
                                .color(egui::Color32::from_rgb(248, 113, 113)),
                            );
                        }
                    });

                    modern_footer(ui, &palette, win_w, |ui| {
                        let can_merge = enough_sources
                            && !mixed_drum_error
                            && !custom_type_mismatch
                            && !custom_missing;
                        if ui
                            .add_enabled(can_merge, egui::Button::new("Merge Tracks"))
                            .clicked()
                        {
                            merge_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );

            if open_custom_editor {
                let is_drum = first_is_drum;
                let base_tr = state.custom_track.clone().unwrap_or_else(|| {
                    if let Some(&first_i) = participating.first() {
                        let mut t = editor.song.tracks[first_i].clone();
                        t.spaces.clear();
                        t.track_effects.clear();
                        t.ext_cc7.clear();
                        t.ext_cc11.clear();
                        t.ext_delay.clear();
                        t.ext_titles.clear();
                        t.ext_colors.clear();
                        t
                    } else if is_drum {
                        Track::new(InstrumentKind::Drums6, 0, 0)
                    } else {
                        Track::new(InstrumentKind::Guitar6, 0, 0)
                    }
                });
                state.editing_custom = Some(NewTrackEditorState {
                    row_idx: 0,
                    lock_drum_mode: is_drum,
                    tab: TrackPropTab::Main,
                    draft: base_tr,
                    selected_preset: "Custom".to_string(),
                    selected_controller: ControllerChoice::Modulation,
                    save_as_open: false,
                    save_as_name: String::new(),
                });
            }

            if let Some(nt) = state.editing_custom.as_mut() {
                let mut finish_sub: Option<bool> = None;
                let sub_closed = modern_window(
                    ctx,
                    &palette,
                    egui::Id::new("merge_tracks_custom_dest_win"),
                    "Configure Destination Track",
                    500.0,
                    |ui, win_w| {
                        render_track_properties_tabs(
                            ui,
                            &palette,
                            win_w,
                            "mt_dst",
                            track_count,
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
                        modern_footer(ui, &palette, win_w, |ui| {
                            if modern_primary_button(ui, &palette, "OK").clicked() {
                                finish_sub = Some(true);
                            }
                            if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                                finish_sub = Some(false);
                            }
                        });
                    },
                );
                if sub_closed && finish_sub.is_none() {
                    finish_sub = Some(false);
                }
                if let Some(accept) = finish_sub {
                    if accept {
                        state.custom_track = Some(nt.draft.clone());
                        state.dest_mode = MergeDestMode::NewCustom;
                    }
                    state.editing_custom = None;
                }
            }

            if merge_clicked {
                let settings = MidiImportSettings::from_options(options);
                match editor.apply_merge_tracks(
                    &selected_sources,
                    &state.dest_mode,
                    state.custom_track.as_ref(),
                    state.source_action,
                    state.merge_fx,
                    &settings,
                ) {
                    Ok((dest_idx, mapped, dropped, oob, removed_cnt, preserved_atr)) => {
                        scroll.scroll_to_cursor = true;
                        let mut details = vec![format!(
                            "Merged into Track {} ({mapped} note(s) mapped).",
                            dest_idx + 1
                        )];
                        if preserved_atr {
                            details.push(
                                "Compatible Alternate-Time Region(s) were preserved cleanly."
                                    .to_string(),
                            );
                        }
                        if dropped > 0 {
                            details.push(format!(
                                "{dropped} note(s) could not fit on the destination track's strings/tuning and were dropped."
                            ));
                            if state.source_action == MergeSourceAction::RemoveIfSuccessful {
                                details.push(
                                    "Because notes were dropped, the source tracks were NOT deleted. Please inspect the merged track and delete the source tracks manually if you are happy with the result."
                                        .to_string(),
                                );
                            }
                        } else if removed_cnt > 0 {
                            details.push(format!(
                                "Removed {removed_cnt} source track(s) after a clean zero-drop merge."
                            ));
                        } else {
                            details.push("Source tracks were kept.".to_string());
                        }
                        next_dialog = Some(ActiveDialog::ConversionWarning {
                            title: if dropped > 0 {
                                "Merge Tracks Notice (Notes Dropped)".to_string()
                            } else {
                                "Merge Tracks Complete".to_string()
                            },
                            out_of_bounds_count: oob,
                            discarded_count: dropped,
                            details,
                        });
                    }
                    Err(err) => {
                        next_error = Some(err);
                    }
                }
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::AddBars {
            num_bars,
            spaces_per_bar,
            at_end,
        } => {
            let mut insert_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_add_bars_win"),
                "Add Bars",
                310.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        egui::Grid::new("add_bars_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                form_label(ui, &palette, "Bars to insert:");
                                modern_number_box(ui, &palette, num_bars, 1..=128, px(84.0));
                                ui.end_row();
                                form_label(ui, &palette, "Spaces per bar:");
                                modern_number_box(ui, &palette, spaces_per_bar, 4..=64, px(84.0));
                                ui.end_row();
                            });
                        ui.add_space(4.0);
                        ui.radio_value(at_end, true, "Append at end of song");
                        ui.radio_value(at_end, false, "Insert before current bar");
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Insert").clicked() {
                            insert_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if insert_clicked {
                editor.add_bars(*num_bars, *spaces_per_bar, *at_end);
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::RecreateBarLines { spaces_per_bar } => {
            let mut apply_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_recreate_bars_win"),
                "Recreate Bar Lines",
                290.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal(|ui| {
                            form_label(ui, &palette, "Spaces per bar:");
                            modern_number_box(ui, &palette, spaces_per_bar, 4..=64, px(84.0));
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Apply").clicked() {
                            apply_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if apply_clicked {
                editor.recreate_bar_lines(*spaces_per_bar);
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::GoToBar { bar } => {
            let max_bar = editor.song.sorted_bar_starts().len().max(1);
            let mut go_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_goto_bar_win"),
                "Go to Bar",
                280.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal(|ui| {
                            form_label(ui, &palette, &format!("Bar (1..={max_bar}):"));
                            modern_number_box(ui, &palette, bar, 1..=max_bar, px(84.0));
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Go").clicked() {
                            go_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if go_clicked {
                let bars = editor.song.sorted_bar_starts();
                if let Some(&plain) = bars.get(bar.saturating_sub(1)) {
                    if let Some(tr) = editor.current_track() {
                        let sp = tr.plain_to_track_space(plain);
                        editor.set_cursor(
                            editor.cursor.track_idx,
                            sp,
                            editor.cursor.visual_string,
                        );
                        scroll.scroll_to_cursor = true;
                    }
                }
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::RepeatClose { count } => {
            let is_existing = editor
                .cursor_close_repeat_bar()
                .is_some_and(|(_, active, _)| active);
            let mut set_clicked = false;
            let mut remove_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_repeat_close_win"),
                "Repeat Close",
                360.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal(|ui| {
                            form_label(ui, &palette, "Repeat Times (jumps back, 1..=99):");
                            modern_number_box(ui, &palette, count, 1..=99, px(68.0));
                        });
                        ui.label(
                            egui::RichText::new("1 = jump back once (plays section twice).")
                                .size(fs(11.0))
                                .color(palette.text_muted),
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Set Close Repeat").clicked() {
                            set_clicked = true;
                        }
                        if is_existing
                            && modern_secondary_button(ui, &palette, "Remove").clicked()
                        {
                            remove_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if set_clicked {
                editor.set_close_repeat(Some(*count));
                close = true;
            } else if remove_clicked {
                editor.set_close_repeat(None);
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::Atr {
            mode,
            custom_num,
            custom_den,
        } => {
            let has_sel = editor.selection.is_some();
            let mut ok_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_atr_win"),
                "Create Alternate-Time Region",
                370.0,
                |ui, win_w| {
                    if let Some(sel) = editor.selection {
                        let sel_count = sel.end_space.saturating_sub(sel.start_space) + 1;
                        modern_body(ui, 14, 10, |ui| {
                            ui.set_width(win_w - DIALOG_PAD_2X);
                            ui.radio_value(mode, AtrMode::Half32nd, "32nd note (2:1)");
                            ui.radio_value(mode, AtrMode::Triplet, "Triplet (3:2)");
                            ui.horizontal(|ui| {
                                ui.radio_value(mode, AtrMode::Custom, "Custom ratio:");
                                let custom_en = *mode == AtrMode::Custom;
                                ui.add_enabled_ui(custom_en, |ui| {
                                    form_label(ui, &palette, "Fit");
                                    modern_number_box(ui, &palette, custom_num, 1..=16, px(46.0));
                                    form_label(ui, &palette, "into");
                                    modern_number_box(ui, &palette, custom_den, 1..=16, px(46.0));
                                });
                            });
                            let space_word = if sel_count == 1 {
                                "space is"
                            } else {
                                "spaces are"
                            };
                            ui.label(
                                egui::RichText::new(format!("{sel_count} {space_word} selected."))
                                    .size(fs(11.0))
                                    .color(palette.text_muted),
                            );
                        });
                        modern_footer(ui, &palette, win_w, |ui| {
                            if modern_primary_button(ui, &palette, "OK").clicked() {
                                ok_clicked = true;
                            }
                            if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                                cancel_clicked = true;
                            }
                        });
                    } else {
                        modern_body(ui, 14, 12, |ui| {
                            ui.set_width(win_w - DIALOG_PAD_2X);
                            ui.add(
                                egui::Label::new(
                                    "You must select at least 1 space before creating an alternate-time region.",
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                        modern_footer(ui, &palette, win_w, |ui| {
                            if modern_primary_button(ui, &palette, "OK").clicked() {
                                cancel_clicked = true;
                            }
                        });
                    }
                },
            );
            if has_sel && ok_clicked {
                let (num, den) = match *mode {
                    AtrMode::Half32nd => (2u8, 1u8),
                    AtrMode::Triplet => (3u8, 2u8),
                    AtrMode::Custom => (*custom_num, *custom_den),
                };
                match editor.apply_atr(den, num) {
                    Ok(()) => close = true,
                    Err(err) => next_error = Some(err),
                }
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::Error(msg) => {
            let msg_text = msg.clone();
            let mut ok_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_error_win"),
                if cfg!(target_os = "macos") { "Downstroke" } else { "Rabit" },
                380.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::WARNING)
                                    .size(fs(22.0))
                                    .color(egui::Color32::from_rgb(239, 68, 68)),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(msg_text).wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "OK").clicked() {
                            ok_clicked = true;
                        }
                    });
                },
            );
            if ok_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ChordScaleHelper {
            tab,
            root_fret,
            chord_idx,
            scale_idx,
            start_visual_str,
            step_spaces,
        } => {
            let max_fret = editor.current_track().map_or(24, |t| t.highest_note);
            let str_count = editor.current_track().map_or(6, |t| t.string_count as usize);
            let mut insert_clicked = false;
            let mut close_clicked = false;
            let is_chord = *tab == HelperTab::Chord;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_chord_scale_win"),
                "Chord & Scale Insertion Helper",
                400.0,
                |ui, win_w| {
                    modern_tabs(
                        ui,
                        &palette,
                        "chord_scale_tabs",
                        win_w,
                        &[
                            (HelperTab::Chord, "Insert Chord"),
                            (HelperTab::Scale, "Insert Scale"),
                        ],
                        tab,
                    );
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        egui::Grid::new("chord_scale_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                form_label(ui, &palette, "Root Fret:");
                                modern_number_box(ui, &palette, root_fret, 0..=max_fret, px(72.0));
                                ui.end_row();
                                match tab {
                                    HelperTab::Chord => {
                                        form_label(
                                            ui,
                                            &palette,
                                            "Lowest Visual String (1=Top):",
                                        );
                                        modern_number_box(
                                            ui,
                                            &palette,
                                            start_visual_str,
                                            0..=str_count.saturating_sub(1),
                                            px(72.0),
                                        );
                                        ui.end_row();
                                        form_label(ui, &palette, "Chord Voicing:");
                                        let lbl = CHORD_TEMPLATES
                                            .get(*chord_idx)
                                            .map_or("Major", |c| c.name);
                                        let chord_items: Vec<(usize, String)> = CHORD_TEMPLATES
                                            .iter()
                                            .enumerate()
                                            .map(|(i, c)| (i, c.name.to_string()))
                                            .collect();
                                        modern_searchable_combo(
                                            ui,
                                            &palette,
                                            "helper_chord_combo",
                                            px(170.0),
                                            lbl,
                                            chord_idx,
                                            &chord_items,
                                        );
                                        ui.end_row();
                                    }
                                    HelperTab::Scale => {
                                        form_label(ui, &palette, "Spacing (spaces/note):");
                                        modern_number_box(ui, &palette, step_spaces, 1..=8, px(72.0));
                                        ui.end_row();
                                        form_label(ui, &palette, "Scale Pattern:");
                                        let lbl = SCALE_TEMPLATES
                                            .get(*scale_idx)
                                            .map_or("Major", |s| s.name);
                                        let scale_items: Vec<(usize, String)> = SCALE_TEMPLATES
                                            .iter()
                                            .enumerate()
                                            .map(|(i, s)| (i, s.name.to_string()))
                                            .collect();
                                        modern_searchable_combo(
                                            ui,
                                            &palette,
                                            "helper_scale_combo",
                                            px(170.0),
                                            lbl,
                                            scale_idx,
                                            &scale_items,
                                        );
                                        ui.end_row();
                                    }
                                }
                            });
                    });
                    let btn_lbl = if is_chord {
                        "Insert Chord"
                    } else {
                        "Insert Scale"
                    };
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, btn_lbl).clicked() {
                            insert_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );
            if insert_clicked {
                if *tab == HelperTab::Chord {
                    if editor.insert_chord(*root_fret, *chord_idx, *start_visual_str) {
                        midi.preview_space(
                            &editor.song,
                            editor.cursor.track_idx,
                            editor.cursor.space_idx,
                            editor.play_while_editing,
                            options,
                        );
                    }
                } else {
                    editor.insert_scale(*root_fret, *scale_idx, *step_spaces);
                }
                close = true;
            } else if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ExportMidi {
            all_tracks,
            include_muted,
            include_bank_selects,
            include_repeats,
            default_file_name,
            track_names,
        } => {
            if track_names.len() < editor.song.tracks.len() {
                let ch_map = editor.song.compute_midi_channel_map();
                for ti in track_names.len()..editor.song.tracks.len() {
                    let tr = &editor.song.tracks[ti];
                    let is_ch10 = ch_map.get(ti).copied() == Some(9);
                    let default_name = tr
                        .ext_title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| track_instrument_name(tr, is_ch10));
                    track_names.push(default_name.to_string());
                }
            }
            let mut save_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_export_midi_win"),
                "Export Standard MIDI (.mid)",
                430.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal(|ui| {
                            ui.radio_value(all_tracks, true, "All Tracks");
                            ui.add_space(10.0);
                            ui.radio_value(all_tracks, false, "Current Track Only");
                        });
                        ui.add_space(4.0);
                        modern_checkbox(
                            ui,
                            &palette,
                            include_muted,
                            "Include muted string ('x') events",
                        );
                        modern_checkbox(
                            ui,
                            &palette,
                            include_bank_selects,
                            "Include Bank Select (CC0)",
                        );
                        modern_checkbox(ui, &palette, include_repeats, "Include repeats");
                        ui.add_space(8.0);
                        modern_section_header(
                            ui,
                            &palette,
                            "Track Names (MIDI Metadata)",
                            None,
                            true,
                        );
                        ui.add_space(4.0);
                        let indices_to_show: Vec<usize> = if *all_tracks {
                            (0..editor.song.tracks.len()).collect()
                        } else if editor.cursor.track_idx < editor.song.tracks.len() {
                            vec![editor.cursor.track_idx]
                        } else {
                            Vec::new()
                        };
                        let name_w = (win_w - DIALOG_PAD_2X - px(76.0)).max(160.0);
                        egui::ScrollArea::vertical()
                            .id_salt("export_midi_track_names")
                            .max_height(px(200.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for ti in indices_to_show {
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            [64.0, 22.0],
                                            egui::Label::new(
                                                egui::RichText::new(format!("Track {}", ti + 1))
                                                    .size(fs(11.5))
                                                    .color(palette.text_muted),
                                            ),
                                        );
                                        modern_text_input(
                                            ui,
                                            &palette,
                                            &mut track_names[ti],
                                            name_w,
                                            "Track name",
                                        );
                                    });
                                    ui.add_space(2.0);
                                }
                            });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Save MIDI...").clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if save_clicked {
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
                    Some(track_names.as_slice()),
                );
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("MIDI File", &["mid", "midi"])
                    .set_file_name(default_file_name.as_str())
                    .save_file()
                {
                    match std::fs::write(&path, bytes) {
                        Ok(_) => {
                            editor.status_notice =
                                Some(format!("Exported MIDI: {}", path.display()))
                        }
                        Err(e) => editor.status_notice = Some(format!("MIDI export failed: {e}")),
                    }
                }
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ExportMusicXml {
            selected_tracks,
            include_muted,
            include_repeats,
            default_file_name,
            track_modes,
            track_clefs,
            track_octave_shifts,
        } => {
            let ch_map = editor.song.compute_midi_channel_map();
            if selected_tracks.len() < editor.song.tracks.len() {
                selected_tracks.resize(editor.song.tracks.len(), true);
            }
            if track_modes.len() < editor.song.tracks.len() {
                for ti in track_modes.len()..editor.song.tracks.len() {
                    let tr = &editor.song.tracks[ti];
                    let is_ch10 = ch_map.get(ti).copied() == Some(9);
                    track_modes.push(suggest_track_mode(tr, is_ch10));
                }
            }
            if track_clefs.len() < editor.song.tracks.len() {
                track_clefs.resize(editor.song.tracks.len(), MusicXmlClef::Auto);
            }
            if track_octave_shifts.len() < editor.song.tracks.len() {
                track_octave_shifts.resize(editor.song.tracks.len(), 0);
            }
            let track_count = editor.song.tracks.len();
            let mut save_clicked = false;
            let mut cancel_clicked = false;
            let mut reset_suggested = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_export_musicxml_win"),
                "Export MusicXML (.musicxml)",
                584.0,
                |ui, win_w| {
                    let any_selected = selected_tracks.iter().take(track_count).any(|&s| s);
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = (win_w - DIALOG_PAD_2X).max(340.0);
                        ui.set_width(inner_w);
                        modern_checkbox(
                            ui,
                            &palette,
                            include_muted,
                            "Include muted string ('x') notes",
                        );
                        modern_checkbox(ui, &palette, include_repeats, "Include repeats");
                        ui.add_space(8.0);
                        modern_section_header(
                            ui,
                            &palette,
                            "Track Notation Format",
                            Some("Select which tracks to export (formats & clefs auto-suggested)"),
                            true,
                        );
                        ui.add_space(4.0);
                        let check_w = 20.0;
                        let mode_w = px(132.0);
                        let clef_w = px(132.0);
                        let oct_w = px(62.0);
                        let label_w =
                            (inner_w - check_w - mode_w - clef_w - oct_w - 36.0).max(120.0);
                        ui.horizontal(|ui| {
                            let mut all_checked =
                                track_count > 0 && selected_tracks.iter().take(track_count).all(|&s| s);
                            let mut toggled_all = false;
                            ui.allocate_ui_with_layout(
                                egui::Vec2::new(check_w, 19.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if modern_checkbox(ui, &palette, &mut all_checked, "")
                                        .on_hover_text("Select / deselect all tracks")
                                        .changed()
                                    {
                                        toggled_all = true;
                                    }
                                },
                            );
                            if toggled_all {
                                for s in selected_tracks.iter_mut().take(track_count) {
                                    *s = all_checked;
                                }
                            }
                            ui.add_sized(
                                [label_w, 16.0],
                                egui::Label::new(
                                    egui::RichText::new("Track")
                                        .size(fs(10.5))
                                        .color(palette.text_muted),
                                ),
                            );
                            ui.add_sized(
                                [mode_w, 16.0],
                                egui::Label::new(
                                    egui::RichText::new("Format")
                                        .size(fs(10.5))
                                        .color(palette.text_muted),
                                ),
                            );
                            ui.add_sized(
                                [clef_w, 16.0],
                                egui::Label::new(
                                    egui::RichText::new("Clef")
                                        .size(fs(10.5))
                                        .color(palette.text_muted),
                                ),
                            );
                            ui.add_sized(
                                [oct_w, 16.0],
                                egui::Label::new(
                                    egui::RichText::new("Oct")
                                        .size(fs(10.5))
                                        .color(palette.text_muted),
                                ),
                            )
                            .on_hover_text(
                                "Optional octave shift for Standard Notation (e.g. +1 to bring guitar-range notes into flute range).",
                            );
                        });
                        ui.add_space(2.0);
                        egui::ScrollArea::vertical()
                            .id_salt("export_musicxml_track_modes")
                            .max_height(px(240.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for ti in 0..track_count {
                                    let tr = &editor.song.tracks[ti];
                                    let is_ch10 = ch_map.get(ti).copied() == Some(9);
                                    let inst_name = track_instrument_name(tr, is_ch10);
                                    let display_name = tr
                                        .ext_title
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(inst_name);
                                    let row_label = format!("Track {} · {}", ti + 1, display_name);
                                    let hover_text = if display_name != inst_name {
                                        format!("Track {}: {} ({})", ti + 1, display_name, inst_name)
                                    } else {
                                        format!("Track {}: {}", ti + 1, inst_name)
                                    };
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            egui::Vec2::new(check_w, 22.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                modern_checkbox(
                                                    ui,
                                                    &palette,
                                                    &mut selected_tracks[ti],
                                                    "",
                                                );
                                            },
                                        );
                                        let is_selected = selected_tracks[ti];
                                        let name_color = if is_selected {
                                            palette.text
                                        } else {
                                            palette.text_muted
                                        };
                                        ui.add_sized(
                                            [label_w, 22.0],
                                            egui::Label::new(
                                                egui::RichText::new(row_label)
                                                    .size(fs(11.5))
                                                    .color(name_color),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(hover_text);
                                        ui.add_enabled_ui(is_selected, |ui| {
                                            let current_mode = track_modes[ti];
                                            modern_combo(
                                                ui,
                                                &palette,
                                                ("export_mxml_mode", ti),
                                                mode_w,
                                                current_mode.label(),
                                                |ui| {
                                                    for mode in MusicXmlTrackMode::ALL {
                                                        ui.selectable_value(
                                                            &mut track_modes[ti],
                                                            mode,
                                                            mode.label(),
                                                        );
                                                    }
                                                },
                                            );
                                            if current_mode == MusicXmlTrackMode::StandardNotation {
                                                let oct = track_octave_shifts[ti];
                                                let suggested_clef = suggest_standard_clef(tr, oct);
                                                let current_clef = track_clefs[ti];
                                                let clef_text = if current_clef == MusicXmlClef::Auto {
                                                    format!("Auto ({})", suggested_clef.label())
                                                } else {
                                                    current_clef.label().to_string()
                                                };
                                                modern_combo(
                                                    ui,
                                                    &palette,
                                                    ("export_mxml_clef", ti),
                                                    clef_w,
                                                    clef_text,
                                                    |ui| {
                                                        for clef in MusicXmlClef::ALL {
                                                            let item_text =
                                                                if clef == MusicXmlClef::Auto {
                                                                    format!(
                                                                        "Auto ({})",
                                                                        suggested_clef.label()
                                                                    )
                                                                } else {
                                                                    clef.label().to_string()
                                                                };
                                                            ui.selectable_value(
                                                                &mut track_clefs[ti],
                                                                clef,
                                                                item_text,
                                                            );
                                                        }
                                                    },
                                                );
                                                let oct_text = if oct > 0 {
                                                    format!("+{oct}")
                                                } else {
                                                    format!("{oct}")
                                                };
                                                modern_combo(
                                                    ui,
                                                    &palette,
                                                    ("export_mxml_oct", ti),
                                                    oct_w,
                                                    oct_text,
                                                    |ui| {
                                                        for shift in [-2_i8, -1, 0, 1, 2] {
                                                            let lbl = if shift > 0 {
                                                                format!("+{shift}")
                                                            } else {
                                                                format!("{shift}")
                                                            };
                                                            ui.selectable_value(
                                                                &mut track_octave_shifts[ti],
                                                                shift,
                                                                lbl,
                                                            );
                                                        }
                                                    },
                                                )
                                                .response
                                                .on_hover_text(
                                                    "Shift exported pitches by octaves (0 keeps original sounding pitch).",
                                                );
                                            } else {
                                                ui.add_sized(
                                                    [clef_w, 22.0],
                                                    egui::Label::new(
                                                        egui::RichText::new("—")
                                                            .size(fs(11.5))
                                                            .color(palette.text_muted),
                                                    ),
                                                );
                                                ui.add_sized(
                                                    [oct_w, 22.0],
                                                    egui::Label::new(
                                                        egui::RichText::new("—")
                                                            .size(fs(11.5))
                                                            .color(palette.text_muted),
                                                    ),
                                                );
                                            }
                                        });
                                    });
                                    ui.add_space(2.0);
                                }
                            });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if modern_secondary_button(ui, &palette, "Auto-Suggest").clicked() {
                                reset_suggested = true;
                            }
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        "Clefs adapt automatically to each track's average note pitch (including Oct shift).",
                                    )
                                    .size(fs(10.5))
                                    .color(palette.text_muted),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        ui.add_enabled_ui(any_selected, |ui| {
                            if modern_primary_button(ui, &palette, "Save MusicXML...").clicked() {
                                save_clicked = true;
                            }
                        });
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if reset_suggested {
                track_modes.clear();
                for ti in 0..track_count {
                    let tr = &editor.song.tracks[ti];
                    let is_ch10 = ch_map.get(ti).copied() == Some(9);
                    track_modes.push(suggest_track_mode(tr, is_ch10));
                }
                track_clefs.fill(MusicXmlClef::Auto);
            }
            if save_clicked {
                let indices: Vec<usize> = (0..track_count)
                    .filter(|&ti| selected_tracks.get(ti).copied().unwrap_or(false))
                    .collect();
                if !indices.is_empty() {
                    let xml = export_musicxml_string(
                        &editor.song,
                        &indices,
                        MusicXmlExportOptions {
                            include_muted_strings: *include_muted,
                            include_repeats: *include_repeats,
                            track_modes: track_modes.clone(),
                            track_clefs: track_clefs.clone(),
                            track_octave_shifts: track_octave_shifts.clone(),
                        },
                    );
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("MusicXML File", &["musicxml", "xml"])
                        .set_file_name(default_file_name.as_str())
                        .save_file()
                    {
                        match std::fs::write(&path, xml.as_bytes()) {
                            Ok(_) => {
                                editor.status_notice =
                                    Some(format!("Exported MusicXML: {}", path.display()))
                            }
                            Err(e) => {
                                editor.status_notice =
                                    Some(format!("MusicXML export failed: {e}"))
                            }
                        }
                    }
                }
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ExportText {
            all_tracks,
            line_width,
            break_at_bar,
            preview,
        } => {
            let mut copy_clicked = false;
            let mut save_clicked = false;
            let mut close_clicked = false;
            let win_closed = modern_window_resizable(
                ctx,
                &palette,
                egui::Id::new("rabit_export_text_win"),
                "Export ASCII Tablature (.txt)",
                egui::Vec2::new(660.0, 440.0),
                egui::Vec2::new(420.0, 260.0),
                |ui, win_w, body_h| {
                    let footer_h = if cfg!(target_os = "macos") { 50.0_f32 } else { 42.0_f32 };
                    let content_h = (body_h - footer_h).max(60.0);
                    let inner_w = (win_w - DIALOG_PAD_2X).max(160.0);

                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(win_w, content_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric((DIALOG_PAD_2X * 0.5) as i8, 10))
                                .show(ui, |ui| {
                                    ui.set_width(inner_w);
                                    ui.spacing_mut().item_spacing = egui::Vec2::new(8.0, 6.0);
                                    let mut regen = false;
                                    ui.horizontal_wrapped(|ui| {
                                        regen |= ui
                                            .radio_value(all_tracks, true, "All Tracks")
                                            .changed();
                                        regen |= ui
                                            .radio_value(all_tracks, false, "Current Track")
                                            .changed();
                                        regen |= modern_checkbox(
                                            ui,
                                            &palette,
                                            break_at_bar,
                                            "Break at Bar Lines",
                                        )
                                        .changed();
                                        form_label(ui, &palette, "Width:");
                                        regen |= modern_number_box(
                                            ui,
                                            &palette,
                                            line_width,
                                            40..=140,
                                            px(62.0),
                                        )
                                        .changed();
                                    });
                                    if regen {
                                        let indices: Vec<usize> = if *all_tracks {
                                            (0..editor.song.tracks.len()).collect()
                                        } else {
                                            vec![editor.cursor.track_idx]
                                        };
                                        *preview = export_ascii_text(
                                            &editor.song,
                                            *line_width,
                                            *break_at_bar,
                                            &indices,
                                        );
                                    }

                                    let box_h = (ui.available_height() - 2.0).max(80.0);
                                    let text_col = palette.text;
                                    let mut no_wrap_layouter =
                                        |ui: &egui::Ui, s: &str, _wrap_width: f32| {
                                            let job = egui::text::LayoutJob::simple(
                                                s.to_owned(),
                                                egui::FontId::monospace(fs(12.0)),
                                                text_col,
                                                f32::INFINITY,
                                            );
                                            ui.fonts(|f| f.layout_job(job))
                                        };

                                    egui::Frame::new()
                                        .fill(palette.input_bg)
                                        .stroke(egui::Stroke::new(1.0_f32, palette.border))
                                        .corner_radius(egui::CornerRadius::same(4))
                                        .inner_margin(egui::Margin::same(6))
                                        .show(ui, |ui| {
                                            let inner_h = (box_h - 12.0).max(60.0);
                                            ui.set_min_size(egui::Vec2::new(
                                                (inner_w - 14.0).max(80.0),
                                                inner_h,
                                            ));
                                            egui::ScrollArea::both()
                                                .id_salt("export_ascii_scroll")
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.add(
                                                        egui::TextEdit::multiline(preview)
                                                            .frame(false)
                                                            .desired_rows(1)
                                                            .desired_width(f32::INFINITY)
                                                            .layouter(&mut no_wrap_layouter),
                                                    );
                                                });
                                        });
                                });
                        },
                    );
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Save .txt...").clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Copy to Clipboard").clicked() {
                            copy_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );
            if copy_clicked {
                ctx.copy_text(preview.clone());
                editor.status_notice = Some("Copied ASCII tablature to clipboard.".to_string());
            }
            if save_clicked {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Text File", &["txt"])
                    .set_file_name("tablature.txt")
                    .save_file()
                {
                    let _ = std::fs::write(&path, preview.as_bytes());
                    editor.status_notice = Some(format!("Saved {}", path.display()));
                }
                close = true;
            } else if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::TimeAtCursor => {
            let mut close_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_time_at_cursor_win"),
                "Time at Cursor",
                360.0,
                |ui, win_w| {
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
                    modern_body(ui, 14, 10, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.label(format!(
                            "Track: {}  |  Bar: {}  |  Space: {}",
                            editor.cursor.track_idx + 1,
                            bar,
                            editor.cursor.space_idx + 1
                        ));
                        ui.label(format!(
                            "Repeats mode: {}",
                            if ignore_rep {
                                "Ignoring repeats"
                            } else {
                                "Playing repeats"
                            }
                        ));
                        let (r, _) = ui.allocate_exact_size(
                            egui::Vec2::new(win_w - DIALOG_PAD_2X, 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().line_segment(
                            [r.left_center(), r.right_center()],
                            egui::Stroke::new(1.0_f32, palette.border_subtle),
                        );
                        ui.strong(format!("Time at cursor: {}", fmt_ms(cur_ms)));
                        ui.strong(format!("Song duration: {}", fmt_ms(dur_ms)));
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "With repeats: {} / {}  |  Ignoring repeats: {} / {}",
                                fmt_ms(ms_rep),
                                fmt_ms(dur_rep),
                                fmt_ms(ms_norep),
                                fmt_ms(dur_norep)
                            ))
                            .size(fs(11.0))
                            .color(palette.text_muted),
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );
            if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::HelpShortcuts => {
            let mut close_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_help_shortcuts_win"),
                if cfg!(target_os = "macos") { "Downstroke Keyboard & Tablature Guide" } else { "Rabit Keyboard & Tablature Guide" },
                640.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        egui::ScrollArea::vertical()
                            .id_salt("help_shortcuts_scroll")
                            .max_height(px(430.0))
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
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
                                            ("⌫", "Clear fret or string effect, or delete the previous character on a text row"),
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
                                    ui.add_space(8.0);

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
                                            ("⌥↑ / ⌥↓", "Raise / lower note or selection by one fret"),
                                            ("⌥⌘↑ / ⌥⌘↓", "Raise / lower note or selection by one octave"),
                                            ("⌘D / ⇧⌘D", "Duplicate current bar / Copy bar into next bar"),
                                            ("⌘A / ⌃L", "Track Properties / Song Info & Sections"),
                                        ],
                                    );
                                    ui.add_space(8.0);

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
                                            ("F / ⇧F", "Open Track Effects, then press T I V P B R M C L E Y N K to jump to a setting"),
                                            ("⌃T / ⌃I / ⌃H / ⌃Q", "Open Tempo / Instrument / Volume / Controller Change"),
                                            ("⌃D / ⌃U", "Toggle Stroke Down / Stroke Up at cursor"),
                                            ("⌘⌫", "Clear Track Effects at cursor or across selection"),
                                            ("Right-Click Selection", "Open Fade/Slide Effect... automation or selective Clear... submenu"),
                                        ],
                                    );
                                    ui.add_space(8.0);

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
                                            ("↩ / ⌘↩", "Play Current Track / Play All Tracks (or F5 / F6)"),
                                            ("↩ while playing", "Stop (or ⌘. or F8)"),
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
                                let m = if cfg!(target_os = "macos") {
                                    "Cmd"
                                } else {
                                    "Ctrl"
                                };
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
                                    "Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z)"
                                };
                                let s_clr_fx = format!("{m}+Backspace");
                                let s_spec_fx = format!("{m}+T / {m}+I / {m}+H / {m}+Q");
                                let s_stroke = format!("{m}+D / {m}+U");
                                let s_bars = format!("| (Pipe) / {m}+K");
                                let s_rep = format!("[ / {m}+E  and  ] / {m}+R");
                                let s_atr = format!("{m}+W / {m}+#");
                                let s_zoom = format!("{m}++ / {m}+- / {m}+0");
                                let s_file = format!("{m}+N / {m}+O / {m}+S / {m}+Shift+S / {m}+,");
                                let s_tabs = format!("{m}+Tab / {m}+Shift+Tab");

                                shortcut_section(
                                    ui,
                                    "help_nav_edit",
                                    "Navigation & Note Entry",
                                    &[
                                        ("0 - 9", "Enter fret or MIDI drum key (two digits combine up to Track Highest Note)"),
                                        ("x / *", "Enter Muted String ('x') or Stop Ring ('*')"),
                                        ("Spacebar", "Clear fret, text, effects, or cleanly aligned ATR slice"),
                                        ("Backspace", "Delete previous character on top/bottom text rows (no-op on notes)"),
                                        ("Arrows", "Move cursor by space or across strings & text rows"),
                                        (s_bar.as_str(), "Move cursor one bar left / right (hold Shift to select)"),
                                        (s_sb.as_str(), "Jump to previous / next Staff Break (hold Shift to select)"),
                                        ("PgUp / PgDn", "Switch to previous / next track (hold Shift to expand selection)"),
                                        (s_home.as_str(), "Jump to first space / last note on active track (hold Shift to select)"),
                                    ],
                                );
                                ui.add_space(8.0);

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
                                        ("Alt+Up / Alt+Down", "Increment / decrement note(s) by 1 semitone / fret"),
                                        (
                                            if cfg!(target_os = "macos") {
                                                "Cmd+Alt+Up / Down"
                                            } else {
                                                "Ctrl+Alt+Up / Down"
                                            },
                                            "Transpose note(s) up / down by 1 octave (12 semitones)",
                                        ),
                                        (s_track.as_str(), "Track Properties / Go to Bar / Title & Info / Song Tempo"),
                                        (s_undo, "Undo / Redo"),
                                    ],
                                );
                                ui.add_space(8.0);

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
                                        ("F / Shift+F", "Open Track Effects (press T/I/V/P/B/R/M/C/L/E/N/K to jump to field)"),
                                        (s_spec_fx.as_str(), "Open Tempo / Instrument / Volume / Controller Change"),
                                        (s_stroke.as_str(), "Toggle Stroke Down / Stroke Up at cursor"),
                                        (s_clr_fx.as_str(), "Clear Track Effects only at cursor or across selection"),
                                        ("Right-Click Selection", "Open Fade/Slide Effect... automation or selective Clear... submenu"),
                                    ],
                                );
                                ui.add_space(8.0);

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
                                        (s_file.as_str(), "New / Open / Save / Save As / Options"),
                                        (s_tabs.as_str(), "Cycle open song tabs forward / backward"),
                                    ],
                                );
                                }
                            });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );
            if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConfirmSaveAll { count } => {
            let mut save_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_confirm_save_all_win"),
                "Save All Open Tabs",
                380.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.add(
                            egui::Label::new(format!(
                                "Save all {count} open tabs? Any untitled tabs will prompt for a file location."
                            ))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Save All").clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if save_clicked {
                dialog_action = DialogAction::ConfirmSaveAll;
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConfirmCloseTab { tab_idx, doc_name } => {
            let idx = *tab_idx;
            let mut save_clicked = false;
            let mut discard_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_confirm_close_tab_win"),
                "Unsaved Tab Changes",
                390.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.add(
                            egui::Label::new(format!(
                                "Save changes to \"{doc_name}\" before closing this tab?"
                            ))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Save").clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Don't Save").clicked() {
                            discard_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if save_clicked {
                dialog_action = DialogAction::CloseTabSaveAndClose(idx);
                close = true;
            } else if discard_clicked {
                dialog_action = DialogAction::CloseTabDiscardAndClose(idx);
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConfirmExit {
            doc_name,
            dirty_count,
        } => {
            let mut save_clicked = false;
            let mut discard_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_confirm_exit_win"),
                "Unsaved Changes",
                410.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        let msg = if *dirty_count > 1 {
                            format!(
                                "{dirty_count} open tabs have unsaved changes. Save \"{doc_name}\" first?"
                            )
                        } else {
                            if cfg!(target_os = "macos") {
                                format!("Save changes to \"{doc_name}\" before quitting Downstroke?")
                            } else {
                                format!("Save changes to \"{doc_name}\" before exiting Rabit?")
                            }
                        };
                        ui.add(egui::Label::new(msg).wrap_mode(egui::TextWrapMode::Wrap));
                    });
                    let save_lbl = if *dirty_count > 1 {
                        "Save & Next"
                    } else {
                        "Save"
                    };
                    let exit_lbl = if *dirty_count > 1 {
                        "Discard All & Exit"
                    } else {
                        "Exit Anyway"
                    };
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, save_lbl).clicked() {
                            save_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, exit_lbl).clicked() {
                            discard_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if save_clicked {
                dialog_action = DialogAction::SaveAndExit;
                close = true;
            } else if discard_clicked {
                dialog_action = DialogAction::DiscardAndExit;
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        #[cfg(not(target_os = "macos"))]
        ActiveDialog::RsynthNotDetected {
            current_track_only,
            start_plain,
            preserve_start_pos,
        } => {
            let mut play_default_clicked = false;
            let mut default_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_rsynth_missing_win"),
                "rSynth Not Detected",
                460.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::WARNING)
                                    .size(fs(22.0))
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
                                ui.label(
                                    egui::RichText::new(
                                        "Start rSynth to stream via Direct Link, or switch Rabit back to the default MIDI output device.",
                                    )
                                    .size(fs(11.0))
                                    .color(palette.text_muted),
                                );
                            });
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Switch & Play").clicked() {
                            play_default_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Switch to Default").clicked() {
                            default_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if play_default_clicked {
                dialog_action = DialogAction::SwitchFromRsynthToDefault {
                    play_after: true,
                    current_track_only: *current_track_only,
                    start_plain: *start_plain,
                    preserve_start_pos: *preserve_start_pos,
                };
                close = true;
            } else if default_clicked {
                dialog_action = DialogAction::SwitchFromRsynthToDefault {
                    play_after: false,
                    current_track_only: *current_track_only,
                    start_plain: *start_plain,
                    preserve_start_pos: *preserve_start_pos,
                };
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        #[cfg(target_os = "macos")]
        ActiveDialog::MidiOutputUnavailable {
            port_name,
            current_track_only,
            start_plain,
            preserve_start_pos,
        } => {
            let mut play_default_clicked = false;
            let mut default_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_midi_out_missing_win"),
                "MIDI Output Unavailable",
                460.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::WARNING)
                                    .size(fs(22.0))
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
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Reconnect the device, or switch Downstroke back to {BUILTIN_SYNTH_PORT_NAME}."
                                    ))
                                    .size(fs(11.0))
                                    .color(palette.text_muted),
                                );
                            });
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Switch & Play").clicked() {
                            play_default_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Switch to Default").clicked() {
                            default_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if play_default_clicked {
                dialog_action = DialogAction::SwitchFromRsynthToDefault {
                    play_after: true,
                    current_track_only: *current_track_only,
                    start_plain: *start_plain,
                    preserve_start_pos: *preserve_start_pos,
                };
                close = true;
            } else if default_clicked {
                dialog_action = DialogAction::SwitchFromRsynthToDefault {
                    play_after: false,
                    current_track_only: *current_track_only,
                    start_plain: *start_plain,
                    preserve_start_pos: *preserve_start_pos,
                };
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::PasteMismatchConfirm => {
            let mut map_clicked = false;
            let mut raw_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_paste_mismatch_win"),
                "Track Tuning / String Mismatch",
                460.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.add(
                            egui::Label::new(
                                "You're attempting to paste to a track that has different strings or tuning — What would you like to do?",
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Map notes to track").clicked() {
                            map_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Raw paste").clicked() {
                            raw_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if map_clicked {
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
            } else if raw_clicked {
                editor.paste_raw();
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConversionWarning {
            title,
            out_of_bounds_count,
            discarded_count,
            details,
        } => {
            let win_title = title.clone();
            let mut ok_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_conv_warning_win"),
                &win_title,
                480.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            let has_warn = *discarded_count > 0 || *out_of_bounds_count > 0;
                            ui.label(
                                egui::RichText::new(if has_warn {
                                    icon::WARNING
                                } else {
                                    icon::INFO
                                })
                                .size(fs(22.0))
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
                                    ui.add_space(4.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("conv_warn_details")
                                        .max_height(px(180.0))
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
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "OK").clicked() {
                            ok_clicked = true;
                        }
                    });
                },
            );
            if ok_clicked || win_closed {
                close = true;
            }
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

            let mut import_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("import_midi_to_song_win"),
                &format!("Import MIDI to Current Song — {}", state.file_name),
                740.0,
                |ui, win_w| {
                    modern_body(ui, 14, 10, |ui| {
                        let inner_w = win_w - DIALOG_PAD_2X;
                        ui.set_width(inner_w);
                        ui.label(
                            egui::RichText::new(
                                "Choose which MIDI tracks to import and where each track should go.",
                            )
                            .color(palette.text_muted),
                        );
                        let (r0, _) = ui.allocate_exact_size(
                            egui::Vec2::new(inner_w, 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().line_segment(
                            [r0.left_center(), r0.right_center()],
                            egui::Stroke::new(1.0_f32, palette.border_subtle),
                        );

                        // Dual-pane aligned headers
                        ui.columns(2, |cols| {
                            cols[0].strong("Source MIDI Tracks");
                            cols[1].strong("Destination in Current Song");
                        });
                        let (r1, _) = ui.allocate_exact_size(
                            egui::Vec2::new(inner_w, 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().line_segment(
                            [r1.left_center(), r1.right_center()],
                            egui::Stroke::new(1.0_f32, palette.border_subtle),
                        );

                    egui::ScrollArea::vertical()
                        .id_salt("import_midi_rows_scroll")
                        .max_height(px(320.0))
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
                                                            tr.string_count = if options
                                                                .midi_import_freeform_8strings
                                                            {
                                                                8
                                                            } else {
                                                                7
                                                            };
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
                                                        .width(px(210.0))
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
                                    tr.string_count = if options.midi_import_freeform_8strings {
                                        8
                                    } else {
                                        7
                                    };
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

                        modern_section_header(ui, &palette, "Existing Track Placement", None, true);
                        ui.horizontal(|ui| {
                            ui.radio_value(
                                &mut state.existing_placement,
                                MidiExistingPlacement::ReplaceFromStart,
                                "Replace existing track(s) from start",
                            );
                            ui.radio_value(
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
                        let total_after = song_track_count + new_count;

                        ui.label(
                            egui::RichText::new(format!(
                                "Tracks after import: {total_after} / {MAX_RABIT_TRACKS}  |  Selected streams: {active_count}"
                            ))
                            .size(fs(11.0))
                            .color(palette.text_muted),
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

                    modern_footer(ui, &palette, win_w, |ui| {
                        if ui
                            .add_enabled_ui(can_import, |ui| {
                                modern_primary_button(ui, &palette, "Import")
                            })
                            .inner
                            .on_disabled_hover_text(import_tip)
                            .clicked()
                        {
                            import_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if import_clicked {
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
                                ImportRowDest::Existing(ti) => MidiImportDest::ExistingTrack(ti),
                                ImportRowDest::NewTrack => {
                                    let nt_idx = new_tracks.len();
                                    let tr = row.new_track.clone().unwrap_or_else(|| {
                                        configure_auto_new_track(
                                            &smf,
                                            &row.info,
                                            &MidiImportSettings::from_options(options),
                                        )
                                    });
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

                        let import_settings = MidiImportSettings::from_options(options);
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
                                    next_dialog = Some(ActiveDialog::ConversionWarning {
                                        title: "MIDI Import Notice".to_string(),
                                        out_of_bounds_count: summary.out_of_bounds_count,
                                        discarded_count: summary.discarded_count,
                                        details: summary.details,
                                    });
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
                        next_error = Some(format!("Failed to parse MIDI file: {e}"));
                    }
                }
            } else if cancel_clicked || win_closed {
                close = true;
            }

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
                let sub_closed = modern_window(
                    ctx,
                    &palette,
                    egui::Id::new("import_midi_new_track_win"),
                    &format!("Configure New Track — {row_name}"),
                    500.0,
                    |ui, win_w| {
                        render_track_properties_tabs(
                            ui,
                            &palette,
                            win_w,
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
                        modern_footer(ui, &palette, win_w, |ui| {
                            if modern_primary_button(ui, &palette, "OK").clicked() {
                                finish_sub = Some(true);
                            }
                            if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                                finish_sub = Some(false);
                            }
                        });
                    },
                );
                if sub_closed && finish_sub.is_none() {
                    finish_sub = Some(false);
                }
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
            let mut ok_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_ext_format_notice_win"),
                ext_label!(" Format"),
                460.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::INFO)
                                    .size(fs(22.0))
                                    .color(egui::Color32::from_rgb(56, 189, 248)),
                            );
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(summary.as_str())
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        if cfg!(target_os = "macos") { "This song goes beyond original TabIt's capabilities. It still saves as a compatible .tbt file that opens in TabIt, but extra metadata, sections, colors, titles, and CC7/CC11 effects only display or play in Downstroke, Rabit and other Extended Format clients. Delay plays in Downstroke only." } else { "This song goes beyond original TabIt's capabilities. It still saves as a compatible .tbt file that opens in TabIt, but extra metadata, sections, colors, titles, and CC7/CC11 effects only display or play in Rabit and other Extended Format clients." },
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Removing all extended data automatically reverts the file to a classic .tbt.",
                                    )
                                    .size(fs(11.0))
                                    .color(palette.text_muted),
                                );
                            });
                        });
                        ui.add_space(6.0);
                        modern_checkbox(
                            ui,
                            &palette,
                            dont_show_again,
                            "Don't show this message again",
                        );
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "OK").clicked() {
                            ok_clicked = true;
                        }
                    });
                },
            );
            if ok_clicked || win_closed {
                if *dont_show_again && ok_clicked {
                    options.seen_extended_format_notice = true;
                    options.save();
                }
                close = true;
            }
        }
        ActiveDialog::ExtIntegrityWarning { warning_lines } => {
            let mut keep_clicked = false;
            let mut reanchor_clicked = false;
            let mut strip_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_ext_integrity_warn_win"),
                "Extended Data Layout Changed",
                480.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::WARNING)
                                    .size(fs(22.0))
                                    .color(egui::Color32::from_rgb(245, 158, 11)),
                            );
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        if cfg!(target_os = "macos") { "This .tbt file appears to have been edited outside this app (for example, in original TabIt). Its bar layout no longer matches the stored integrity check, so timeline-anchored extended markers (sections, CC7/CC11, title/color changes) may be shifted." } else { "This .tbt file appears to have been edited outside Rabit (for example, in original TabIt). Its bar layout no longer matches the stored integrity check, so timeline-anchored extended markers (sections, CC7/CC11, title/color changes) may be shifted." },
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                if !warning_lines.is_empty() {
                                    ui.add_space(4.0);
                                    for line in warning_lines.iter().take(6) {
                                        ui.label(
                                            egui::RichText::new(format!("• {line}"))
                                                .size(fs(11.0))
                                                .color(palette.text_muted),
                                        );
                                    }
                                }
                            });
                        });
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            if modern_primary_button(ui, &palette, "Keep (shifted) & review")
                                .clicked()
                            {
                                keep_clicked = true;
                            }
                            if modern_secondary_button(
                                ui,
                                &palette,
                                "Re-anchor to current layout",
                            )
                            .clicked()
                            {
                                reanchor_clicked = true;
                            }
                            if modern_secondary_button(
                                ui,
                                &palette,
                                "Strip timeline extended data (keep metadata)",
                            )
                            .clicked()
                            {
                                strip_clicked = true;
                            }
                        });
                    });
                },
            );
            if keep_clicked || win_closed {
                editor.status_notice = Some(
                    "Kept extended data as loaded. Review markers or re-anchor in Title & Comments."
                        .to_string(),
                );
                close = true;
            } else if reanchor_clicked {
                editor.song.ext_integrity_status = IntegrityStatus::Match;
                editor.song.ext_warnings.clear();
                editor.dirty = true;
                editor.status_notice = Some(
                    "Re-anchored extended data to current layout. Save to update the integrity check."
                        .to_string(),
                );
                close = true;
            } else if strip_clicked {
                editor.push_undo();
                editor.song.strip_timeline_ext_data();
                editor.song.ext_integrity_status = IntegrityStatus::None;
                editor.song.ext_warnings.clear();
                editor.status_notice = Some(
                    "Stripped timeline extended events while preserving song metadata."
                        .to_string(),
                );
                close = true;
            }
        }
        ActiveDialog::Skills(state) => {
            let has_selection = editor.selection.is_some();
            if state.scope == SkillScope::Selection && !has_selection {
                state.scope = SkillScope::Track;
            }
            if state.selected_idx >= state.skills.len() && !state.skills.is_empty() {
                state.selected_idx = 0;
            }

            let mut run_clicked = false;
            let mut preview_clicked = false;
            let mut refresh_clicked = false;
            let mut open_folder_clicked = false;
            let mut export_clicked = false;
            let mut close_clicked = false;
            let mut pending_select: Option<usize> = None;

            let win_closed = modern_window_resizable(
                ctx,
                &palette,
                egui::Id::new("rabit_skills_win"),
                "Skills",
                egui::Vec2::new(720.0, 520.0),
                egui::Vec2::new(580.0, 400.0),
                |ui, win_w, body_h| {
                    let footer_h = if cfg!(target_os = "macos") { 50.0_f32 } else { 42.0_f32 };
                    let content_h = (body_h - footer_h).max(160.0);
                    let inner_w = (win_w - 24.0).max(400.0);

                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(win_w, content_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            modern_body(ui, 12, 10, |ui| {
                                ui.set_width(inner_w);
                                ui.set_max_height((content_h - 20.0).max(120.0));

                                if !state.warnings.is_empty() {
                                    egui::Frame::new()
                                        .fill(if palette.is_light {
                                            egui::Color32::from_rgb(254, 243, 199)
                                        } else {
                                            egui::Color32::from_rgb(69, 44, 15)
                                        })
                                        .stroke(egui::Stroke::new(
                                            1.0_f32,
                                            egui::Color32::from_rgb(217, 119, 6),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(4))
                                        .inner_margin(egui::Margin::symmetric(8, 5))
                                        .show(ui, |ui| {
                                            ui.set_width((inner_w - 16.0).max(120.0));
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{} {} user skill file(s) failed to load: {}",
                                                    icon::WARNING,
                                                    state.warnings.len(),
                                                    state.warnings[0]
                                                ))
                                                .size(fs(11.0))
                                                .color(palette.text),
                                            );
                                        });
                                }

                                let list_w = px(228.0_f32);
                                let gap = 12.0_f32;
                                let detail_w = (inner_w - list_w - gap - 2.0).max(240.0);
                                let pane_h = (ui.available_height() - 2.0).max(100.0);

                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;

                                    // Left pane: search + skill list
                                    ui.allocate_ui_with_layout(
                                        egui::Vec2::new(list_w, pane_h),
                                        egui::Layout::top_down(egui::Align::LEFT),
                                        |ui| {
                                            ui.set_width(list_w);
                                            ui.spacing_mut().item_spacing.y = 6.0;
                                            let filter = modern_text_input(
                                                ui,
                                                &palette,
                                                &mut state.search,
                                                list_w,
                                                "Filter skills...",
                                            );
                                            keep_return(&filter);

                                            let query = state.search.trim().to_ascii_lowercase();
                                            let filtered: Vec<usize> = state
                                                .skills
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, s)| {
                                                    if query.is_empty() {
                                                        return true;
                                                    }
                                                    s.spec
                                                        .name
                                                        .to_ascii_lowercase()
                                                        .contains(&query)
                                                        || s.spec
                                                            .category
                                                            .to_ascii_lowercase()
                                                            .contains(&query)
                                                        || s.spec
                                                            .description
                                                            .to_ascii_lowercase()
                                                            .contains(&query)
                                                })
                                                .map(|(i, _)| i)
                                                .collect();

                                            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
                                            for idx in filtered {
                                                let loaded = &state.skills[idx];
                                                let cat = if loaded.spec.category.trim().is_empty() {
                                                    if loaded.built_in {
                                                        "General"
                                                    } else {
                                                        "User"
                                                    }
                                                } else {
                                                    loaded.spec.category.as_str()
                                                };
                                                if let Some((_, items)) = groups
                                                    .iter_mut()
                                                    .find(|(c, _)| c.eq_ignore_ascii_case(cat))
                                                {
                                                    items.push(idx);
                                                } else {
                                                    groups.push((cat.to_string(), vec![idx]));
                                                }
                                            }

                                            let list_frame_h = (ui.available_height() - 2.0).max(80.0);
                                            let list_scroll_h = (list_frame_h - 12.0).max(60.0);
                                            let list_inner_w = (list_w - 10.0).max(120.0);

                                            egui::Frame::new()
                                                .fill(palette.surface)
                                                .stroke(egui::Stroke::new(1.0_f32, palette.border))
                                                .corner_radius(egui::CornerRadius::same(4))
                                                .inner_margin(egui::Margin::same(4))
                                                .show(ui, |ui| {
                                                    ui.set_min_size(egui::Vec2::new(
                                                        list_inner_w,
                                                        list_scroll_h,
                                                    ));
                                                    ui.set_max_size(egui::Vec2::new(
                                                        list_inner_w,
                                                        list_scroll_h,
                                                    ));
                                                    egui::ScrollArea::vertical()
                                                        .id_salt("skills_list_scroll")
                                                        .max_height(list_scroll_h)
                                                        .auto_shrink([false, false])
                                                        .show(ui, |ui| {
                                                            if groups.is_empty() {
                                                                ui.add_space(12.0);
                                                                ui.label(
                                                                    egui::RichText::new(
                                                                        "No matching skills.",
                                                                    )
                                                                    .size(fs(11.5))
                                                                    .color(palette.text_muted),
                                                                );
                                                            }
                                                            for (gi, (cat, indices)) in
                                                                groups.iter().enumerate()
                                                            {
                                                                if gi > 0 {
                                                                    ui.add_space(6.0);
                                                                }
                                                                ui.label(
                                                                    egui::RichText::new(
                                                                        cat.to_ascii_uppercase(),
                                                                    )
                                                                    .size(fs(9.5))
                                                                    .strong()
                                                                    .color(palette.text_muted),
                                                                );
                                                                for &idx in indices {
                                                                    let loaded = &state.skills[idx];
                                                                    let is_sel =
                                                                        idx == state.selected_idx;
                                                                    let item_w = (list_w - 20.0)
                                                                        .max(120.0);
                                                                    let label_txt = if loaded
                                                                        .built_in
                                                                    {
                                                                        loaded.spec.name.clone()
                                                                    } else {
                                                                        format!(
                                                                            "{}  [User]",
                                                                            loaded.spec.name
                                                                        )
                                                                    };
                                                                    let (rect, resp) = ui
                                                                        .allocate_exact_size(
                                                                            egui::Vec2::new(
                                                                                item_w, 24.0,
                                                                            ),
                                                                            egui::Sense::click(),
                                                                        );
                                                                    if resp.hovered() {
                                                                        ui.ctx().set_cursor_icon(
                                                                            egui::CursorIcon::PointingHand,
                                                                        );
                                                                    }
                                                                    if is_sel {
                                                                        ui.painter().rect_filled(
                                                                            rect,
                                                                            egui::CornerRadius::same(4),
                                                                            palette.accent,
                                                                        );
                                                                    } else if resp.hovered() {
                                                                        ui.painter().rect_filled(
                                                                            rect,
                                                                            egui::CornerRadius::same(4),
                                                                            if palette.is_light {
                                                                                egui::Color32::from_black_alpha(12)
                                                                            } else {
                                                                                egui::Color32::from_white_alpha(14)
                                                                            },
                                                                        );
                                                                    }
                                                                    let fg = if is_sel {
                                                                        palette.accent_fg
                                                                    } else {
                                                                        palette.text
                                                                    };
                                                                    ui.painter().text(
                                                                        egui::Pos2::new(
                                                                            rect.left() + 8.0,
                                                                            rect.center().y,
                                                                        ),
                                                                        egui::Align2::LEFT_CENTER,
                                                                        label_txt,
                                                                        egui::FontId::proportional(
                                                                            11.5,
                                                                        ),
                                                                        fg,
                                                                    );
                                                                    if resp.clicked() && !is_sel {
                                                                        pending_select = Some(idx);
                                                                    }
                                                                }
                                                            }
                                                        });
                                                });
                                        },
                                    );

                                    // Right pane: details, scope, params, preview
                                    ui.allocate_ui_with_layout(
                                        egui::Vec2::new(detail_w, pane_h),
                                        egui::Layout::top_down(egui::Align::LEFT),
                                        |ui| {
                                            let detail_scroll_h = (pane_h - 4.0).max(80.0);
                                            ui.set_min_size(egui::Vec2::new(
                                                detail_w,
                                                detail_scroll_h,
                                            ));
                                            ui.set_max_size(egui::Vec2::new(
                                                detail_w,
                                                detail_scroll_h,
                                            ));
                                            egui::ScrollArea::vertical()
                                                .id_salt("skills_detail_scroll")
                                                .max_height(detail_scroll_h)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.set_width((detail_w - 14.0).max(180.0));
                                                    if let Some(loaded) =
                                                        state.skills.get(state.selected_idx)
                                                    {
                                            let spec = &loaded.spec;
                                            let mode_label = match spec.output_mode {
                                                SkillOutputMode::InPlace => "In Place",
                                                SkillOutputMode::NewTrack => "New Track",
                                            };
                                            let origin_label = if loaded.built_in {
                                                "Built-in"
                                            } else {
                                                "User JSON"
                                            };
                                            let sub = format!(
                                                "{} · {} · {} · {} step(s)",
                                                if spec.category.is_empty() {
                                                    "General"
                                                } else {
                                                    spec.category.as_str()
                                                },
                                                mode_label,
                                                origin_label,
                                                spec.steps.len(),
                                            );
                                            modern_section_header(
                                                ui,
                                                &palette,
                                                &spec.name,
                                                Some(&sub),
                                                false,
                                            );
                                            if !spec.description.is_empty() {
                                                ui.add_space(4.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&spec.description)
                                                            .size(fs(11.5))
                                                            .color(palette.text),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                                );
                                            }

                                            ui.add_space(8.0);
                                            modern_section_header(
                                                ui,
                                                &palette,
                                                "Scope",
                                                None,
                                                true,
                                            );
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                ui.add_enabled_ui(has_selection, |ui| {
                                                    ui.radio_value(
                                                        &mut state.scope,
                                                        SkillScope::Selection,
                                                        "Selection",
                                                    );
                                                });
                                                ui.radio_value(
                                                    &mut state.scope,
                                                    SkillScope::Track,
                                                    "Active Track",
                                                );
                                                ui.radio_value(
                                                    &mut state.scope,
                                                    SkillScope::Song,
                                                    "All Tracks",
                                                );
                                            });
                                            if !has_selection {
                                                ui.label(
                                                    egui::RichText::new(
                                                        "Select notes on the canvas to enable Selection scope.",
                                                    )
                                                    .size(fs(10.5))
                                                    .color(palette.text_muted),
                                                );
                                            }

                                            if !spec.params.is_empty() {
                                                ui.add_space(8.0);
                                                modern_section_header(
                                                    ui,
                                                    &palette,
                                                    "Parameters",
                                                    None,
                                                    true,
                                                );
                                                ui.add_space(4.0);
                                                egui::Grid::new("skills_params_grid")
                                                    .num_columns(2)
                                                    .spacing([12.0, 6.0])
                                                    .show(ui, |ui| {
                                                        for p in &spec.params {
                                                            form_label(ui, &palette, &p.label);
                                                            match &p.kind {
                                                                SkillParamKind::Note { default } => {
                                                                    let val = state
                                                                        .param_values
                                                                        .entry(p.key.clone())
                                                                        .or_insert_with(|| {
                                                                            default.clone()
                                                                        });
                                                                    ui.horizontal(|ui| {
                                                                        if modern_text_input(
                                                                            ui,
                                                                            &palette,
                                                                            val,
                                                                            px(96.0),
                                                                            default,
                                                                        )
                                                                        .changed()
                                                                        {
                                                                            state.preview_lines.clear();
                                                                            state.status_error = None;
                                                                        }
                                                                        match parse_note_name(val) {
                                                                            Ok(midi_n) => {
                                                                                ui.label(
                                                                                    egui::RichText::new(
                                                                                        format!("MIDI {midi_n}"),
                                                                                    )
                                                                                    .size(fs(10.5))
                                                                                    .color(palette.text_muted),
                                                                                );
                                                                            }
                                                                            Err(_) => {
                                                                                ui.label(
                                                                                    egui::RichText::new(
                                                                                        "Invalid note",
                                                                                    )
                                                                                    .size(fs(10.5))
                                                                                    .color(egui::Color32::from_rgb(220, 60, 60)),
                                                                                );
                                                                            }
                                                                        }
                                                                    });
                                                                }
                                                                SkillParamKind::Int {
                                                                    default,
                                                                    min,
                                                                    max,
                                                                } => {
                                                                    let entry = state
                                                                        .param_values
                                                                        .entry(p.key.clone())
                                                                        .or_insert_with(|| {
                                                                            default.to_string()
                                                                        });
                                                                    let mut num = entry
                                                                        .trim()
                                                                        .parse::<i32>()
                                                                        .unwrap_or(*default)
                                                                        .clamp(*min, *max);
                                                                    if modern_number_box(
                                                                        ui,
                                                                        &palette,
                                                                        &mut num,
                                                                        *min..=*max,
                                                                        px(96.0),
                                                                    )
                                                                    .changed()
                                                                    {
                                                                        *entry = num.to_string();
                                                                        state.preview_lines.clear();
                                                                        state.status_error = None;
                                                                    }
                                                                }
                                                                SkillParamKind::Bool { default } => {
                                                                    let entry = state
                                                                        .param_values
                                                                        .entry(p.key.clone())
                                                                        .or_insert_with(|| {
                                                                            default.to_string()
                                                                        });
                                                                    let mut b = matches!(
                                                                        entry
                                                                            .trim()
                                                                            .to_ascii_lowercase()
                                                                            .as_str(),
                                                                        "true" | "1" | "yes"
                                                                    );
                                                                    if modern_checkbox(
                                                                        ui, &palette, &mut b, "",
                                                                    )
                                                                    .changed()
                                                                    {
                                                                        *entry = b.to_string();
                                                                        state.preview_lines.clear();
                                                                        state.status_error = None;
                                                                    }
                                                                }
                                                                SkillParamKind::Choice {
                                                                    options: opts,
                                                                    default,
                                                                } => {
                                                                    let entry = state
                                                                        .param_values
                                                                        .entry(p.key.clone())
                                                                        .or_insert_with(|| {
                                                                            default.clone()
                                                                        });
                                                                    let combo_w = px(190.0_f32);
                                                                    let selected_disp = entry
                                                                        .replace('_', " ");
                                                                    modern_combo(
                                                                        ui,
                                                                        &palette,
                                                                        format!(
                                                                            "skill_param_{}_{}",
                                                                            spec.id, p.key
                                                                        ),
                                                                        combo_w,
                                                                        selected_disp,
                                                                        |ui| {
                                                                            for opt in opts {
                                                                                let disp = opt
                                                                                    .replace('_', " ");
                                                                                if ui
                                                                                    .selectable_label(
                                                                                        entry == opt,
                                                                                        disp,
                                                                                    )
                                                                                    .clicked()
                                                                                {
                                                                                    *entry = opt
                                                                                        .clone();
                                                                                    state
                                                                                        .preview_lines
                                                                                        .clear();
                                                                                    state
                                                                                        .status_error =
                                                                                        None;
                                                                                }
                                                                            }
                                                                        },
                                                                    );
                                                                }
                                                            }
                                                            ui.end_row();
                                                        }
                                                    });
                                            }

                                            if let Some(err) = &state.status_error {
                                                ui.add_space(8.0);
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{} {err}",
                                                        icon::WARNING
                                                    ))
                                                    .size(fs(11.5))
                                                    .color(egui::Color32::from_rgb(220, 60, 60)),
                                                );
                                            }
                                            if let Some(info) = &state.status_info {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    egui::RichText::new(info)
                                                        .size(fs(11.0))
                                                        .color(palette.text_muted),
                                                );
                                            }
                                            if !state.preview_lines.is_empty() {
                                                ui.add_space(8.0);
                                                egui::Frame::new()
                                                    .fill(palette.surface)
                                                    .stroke(egui::Stroke::new(
                                                        1.0_f32,
                                                        palette.border_subtle,
                                                    ))
                                                    .corner_radius(egui::CornerRadius::same(4))
                                                    .inner_margin(egui::Margin::symmetric(10, 7))
                                                    .show(ui, |ui| {
                                                        ui.set_width((detail_w - 36.0).max(160.0));
                                                        for line in &state.preview_lines {
                                                            ui.label(
                                                                egui::RichText::new(line)
                                                                    .size(fs(11.0))
                                                                    .color(palette.text),
                                                            );
                                                        }
                                                    });
                                            }

                                            ui.add_space(10.0);
                                            ui.horizontal(|ui| {
                                                if modern_secondary_button(
                                                    ui,
                                                    &palette,
                                                    "Export JSON",
                                                )
                                                .on_hover_text(
                                                    "Save a copy of this skill to your user skills folder to customize it.",
                                                )
                                                .clicked()
                                                {
                                                    export_clicked = true;
                                                }
                                                if modern_secondary_button(
                                                    ui,
                                                    &palette,
                                                    "Open Skills Folder",
                                                )
                                                .clicked()
                                                {
                                                    open_folder_clicked = true;
                                                }
                                                if modern_secondary_button(ui, &palette, "Refresh")
                                                    .clicked()
                                                {
                                                    refresh_clicked = true;
                                                }
                                            });
                                        } else {
                                            ui.label(
                                                egui::RichText::new("No skills available.")
                                                    .color(palette.text_muted),
                                            );
                                        }
                                                });
                                        },
                                    );
                                });
                            });
                        },
                    );

                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "Run Skill").clicked() {
                            run_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Preview").clicked() {
                            preview_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Close").clicked() {
                            close_clicked = true;
                        }
                    });
                },
            );

            if let Some(idx) = pending_select {
                state.select_skill(idx, has_selection);
            }
            if refresh_clicked {
                let prev_id = state
                    .skills
                    .get(state.selected_idx)
                    .map(|s| s.spec.id.clone());
                let (skills, warnings) = load_all_skills();
                state.skills = skills;
                state.warnings = warnings;
                let new_idx = prev_id
                    .and_then(|id| state.skills.iter().position(|s| s.spec.id == id))
                    .unwrap_or(0);
                state.select_skill(new_idx, has_selection);
                state.status_info = Some(format!(
                    "Reloaded {} skill(s).",
                    state.skills.len()
                ));
            }
            if open_folder_clicked {
                if let Some(dir) = AppOptions::skills_dir() {
                    match open_folder_in_os(&dir) {
                        Ok(()) => {
                            state.status_error = None;
                            state.status_info = Some(format!("Opened {}", dir.display()));
                        }
                        Err(e) => {
                            state.status_error = Some(e);
                        }
                    }
                } else {
                    state.status_error =
                        Some("Could not determine the skills folder on this system.".to_string());
                }
            }
            if export_clicked {
                if let Some(loaded) = state.skills.get(state.selected_idx).cloned() {
                    if let Some(dir) = AppOptions::skills_dir() {
                        match save_skill_json(&loaded.spec, &dir) {
                            Ok(path) => {
                                state.status_error = None;
                                state.status_info = Some(format!(
                                    "Saved JSON to {}",
                                    path.display()
                                ));
                            }
                            Err(e) => {
                                state.status_error = Some(e);
                            }
                        }
                    } else {
                        state.status_error =
                            Some("Could not determine the skills folder on this system.".to_string());
                    }
                }
            }
            if preview_clicked {
                if let Some(loaded) = state.skills.get(state.selected_idx).cloned() {
                    let sel = editor.selection.map(|s| {
                        (
                            s.track_idx,
                            s.start_space,
                            s.end_space,
                            editor.select_all_tracks,
                        )
                    });
                    match run_skill_on_song(
                        &editor.song,
                        &loaded.spec,
                        state.scope,
                        editor.cursor.track_idx,
                        sel,
                        &state.param_values,
                        editor.next_uid(),
                        true,
                    ) {
                        Ok((_, report)) => {
                            state.status_error = None;
                            state.preview_lines = report.format_lines(true);
                        }
                        Err(e) => {
                            state.preview_lines.clear();
                            state.status_error = Some(e);
                        }
                    }
                }
            }
            if run_clicked {
                if let Some(loaded) = state.skills.get(state.selected_idx).cloned() {
                    let sel = editor.selection.map(|s| {
                        (
                            s.track_idx,
                            s.start_space,
                            s.end_space,
                            editor.select_all_tracks,
                        )
                    });
                    match run_skill_on_song(
                        &editor.song,
                        &loaded.spec,
                        state.scope,
                        editor.cursor.track_idx,
                        sel,
                        &state.param_values,
                        editor.next_uid(),
                        false,
                    ) {
                        Ok((Some(new_song), report)) => {
                            let created = report.tracks_created;
                            let lines = report.format_lines(false);
                            editor.apply_skill_song(new_song, created);
                            editor.status_notice = Some(format!(
                                "Ran skill '{}': {} → {} note(s).",
                                loaded.spec.name, report.notes_in, report.notes_out
                            ));
                            if report.notes_oob > 0 || report.notes_dropped > 0 {
                                next_dialog = Some(ActiveDialog::ConversionWarning {
                                    title: format!("Skill: {}", loaded.spec.name),
                                    out_of_bounds_count: report.notes_oob,
                                    discarded_count: report.notes_dropped,
                                    details: lines,
                                });
                            } else {
                                close = true;
                            }
                        }
                        Ok((None, report)) => {
                            state.status_error = None;
                            state.preview_lines = report.format_lines(true);
                        }
                        Err(e) => {
                            state.status_error = Some(e);
                        }
                    }
                }
            }
            if close_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConfirmRemoveUnusedBars { bar_count } => {
            let count = *bar_count;
            let mut confirm_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_confirm_rm_unused_bars_win"),
                "Remove Unused Bars",
                390.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        let msg = if count > 0 {
                            format!(
                                "Remove {count} trailing unused bar(s) from the end of the song (after the cursor position)?"
                            )
                        } else {
                            "No trailing unused bars were found after the cursor position."
                                .to_string()
                        };
                        ui.add(egui::Label::new(msg).wrap_mode(egui::TextWrapMode::Wrap));
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if count > 0 {
                            if modern_primary_button(ui, &palette, "Remove").clicked() {
                                confirm_clicked = true;
                            }
                            if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                                cancel_clicked = true;
                            }
                        } else if modern_primary_button(ui, &palette, "OK").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if confirm_clicked {
                editor.remove_unused_bars_after_cursor();
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
        }
        ActiveDialog::ConfirmDroppedMidi { path, file_name } => {
            let mut new_song_clicked = false;
            let mut current_song_clicked = false;
            let mut cancel_clicked = false;
            let win_closed = modern_window(
                ctx,
                &palette,
                egui::Id::new("rabit_confirm_dropped_midi_win"),
                "Import MIDI File",
                430.0,
                |ui, win_w| {
                    modern_body(ui, 14, 12, |ui| {
                        ui.set_width(win_w - DIALOG_PAD_2X);
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(icon::MUSIC_NOTES)
                                    .size(fs(22.0))
                                    .color(palette.accent),
                            );
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(format!(
                                        "How would you like to import \"{file_name}\"?"
                                    ))
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "New Song opens it in a new tab using your MIDI Import settings. Current Song opens the track mapper window.",
                                    )
                                    .size(fs(11.0))
                                    .color(palette.text_muted),
                                );
                            });
                        });
                    });
                    modern_footer(ui, &palette, win_w, |ui| {
                        if modern_primary_button(ui, &palette, "New Song").clicked() {
                            new_song_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Current Song").clicked() {
                            current_song_clicked = true;
                        }
                        if modern_secondary_button(ui, &palette, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                },
            );
            if new_song_clicked {
                dialog_action = DialogAction::ImportDroppedMidi {
                    path: path.clone(),
                    as_new_song: true,
                };
                close = true;
            } else if current_song_clicked {
                dialog_action = DialogAction::ImportDroppedMidi {
                    path: path.clone(),
                    as_new_song: false,
                };
                close = true;
            } else if cancel_clicked || win_closed {
                close = true;
            }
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
    palette: &ThemePalette,
    win_w: f32,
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
    modern_tabs(
        ui,
        palette,
        (id_prefix, "track_prop_tabs"),
        win_w,
        &[
            (TrackPropTab::Main, "Main"),
            (TrackPropTab::Tuning, "Tuning"),
            (TrackPropTab::Playback, "Playback"),
        ],
        tab,
    );

    let body_w = (win_w - DIALOG_PAD_2X).max(260.0);
    let ctrl_col_w = (body_w - px(118.0)).max(180.0);

    modern_body(ui, 14, 10, |ui| match tab {
        TrackPropTab::Main => {
            modern_section_header(ui, palette, "Instrument", None, false);
            ui.columns(2, |cols| {
                let pairs: [&[InstrumentKind]; 2] = [
                    &[
                        InstrumentKind::Bass4,
                        InstrumentKind::Bass5,
                        InstrumentKind::Banjo5,
                        InstrumentKind::Drums6,
                    ],
                    &[
                        InstrumentKind::Guitar6,
                        InstrumentKind::Guitar7,
                        InstrumentKind::Guitar8,
                    ],
                ];
                for (col_idx, group) in pairs.iter().enumerate() {
                    for &k in *group {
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

            modern_section_header(ui, palette, "Text Lines", None, true);
            modern_checkbox(ui, palette, &mut draft.show_top_line_text, "Text Line on Top");
            modern_checkbox(
                ui,
                palette,
                &mut draft.show_bottom_line_text,
                "Text Line on Bottom",
            );

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                form_label(ui, palette, "Highest number that may be entered:");
                if modern_number_box(ui, palette, &mut draft.highest_note, 1..=99, px(64.0)).changed() {
                    if let Some(err) = tuning_error.as_deref_mut() {
                        *err = None;
                    }
                }
            });

            modern_section_header(
                ui,
                palette,
                ext_label!(""),
                Some("Optional; ignored by original TabIt"),
                true,
            );
            ui.add_space(2.0);
            egui::Grid::new((id_prefix, "ext_main_grid"))
                .num_columns(2)
                .spacing([14.0, 10.0])
                .min_col_width(px(104.0))
                .show(ui, |ui| {
                    form_label(ui, palette, "Custom Title");
                    let mut title_buf = draft.ext_title.clone().unwrap_or_default();
                    if modern_text_input(
                        ui,
                        palette,
                        &mut title_buf,
                        ctrl_col_w.min(290.0),
                        "Defaults to instrument name",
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

                    form_label(ui, palette, "Subtitle");
                    let mut sub_buf = draft.ext_subtitle.clone().unwrap_or_default();
                    if modern_text_input(
                        ui,
                        palette,
                        &mut sub_buf,
                        ctrl_col_w.min(290.0),
                        "e.g., Rhythm, Lead, Clean",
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

                    form_label(ui, palette, "Track Color");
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
                        if modern_text_input(ui, palette, &mut hex_buf, px(96.0), "#RRGGBB").changed() {
                            draft.ext_color = if hex_buf.trim().is_empty() {
                                None
                            } else {
                                Some(normalize_hex_color(&hex_buf).unwrap_or(hex_buf))
                            };
                        }
                        if draft.ext_color.is_some()
                            && modern_secondary_button(ui, palette, "Clear").clicked()
                        {
                            draft.ext_color = None;
                        }
                    });
                    ui.end_row();

                    form_label(ui, palette, "Capo");
                    ui.horizontal(|ui| {
                        let mut capo_val = draft.capo.unwrap_or(0);
                        if modern_number_box(ui, palette, &mut capo_val, 0..=24, px(68.0)).changed() {
                            draft.capo = if capo_val == 0 { None } else { Some(capo_val) };
                        }
                        ui.label(
                            egui::RichText::new("Visual only; does not shift playback")
                                .size(fs(11.0))
                                .color(palette.text_muted),
                        );
                    });
                    ui.end_row();
                });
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
                modern_section_header(&mut cols[0], palette, "Tuning", None, false);
                let left_body_top = cols[0].cursor().top();

                modern_section_header(&mut cols[1], palette, "Presets", None, false);
                egui::Frame::new()
                    .fill(palette.input_bg)
                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(6))
                    .show(&mut cols[1], |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt((id_prefix, "tuning_presets_scroll"))
                            .max_height(px(152.0))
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
                    if modern_secondary_button(ui, palette, "Save As...").clicked() {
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
                        .add_enabled_ui(is_user_selected, |ui| {
                            modern_secondary_button(ui, palette, "Delete")
                        })
                        .inner
                        .clicked()
                    {
                        options.delete_user_tuning(draft.instrument_kind, selected_preset);
                        *selected_preset = match_tuning_preset_name(options, draft);
                    }
                    if modern_secondary_button(ui, palette, "Set Default").clicked() {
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
                    if modern_secondary_button(ui, palette, "Reset...").clicked() {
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
                        form_label(ui, palette, "Name:");
                        modern_text_input(ui, palette, save_as_name, px(118.0), "Preset name");
                        if modern_primary_button(ui, palette, "Save").clicked() {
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
                let btn_w = 26.0_f32;
                let mid_w = px(78.0_f32);
                let row_h = 24.0_f32;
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
                                draft.tuning[ls] =
                                    draft.tuning[ls].saturating_sub(1).clamp(min_off, max_off);
                                *selected_preset = match_tuning_preset_name(options, draft);
                                if let Some(err) = tuning_error.as_deref_mut() {
                                    *err = None;
                                }
                            }
                            ui.add_sized(
                                [mid_w, row_h],
                                egui::Button::new(egui::RichText::new(disp).monospace().strong())
                                    .fill(palette.input_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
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
                                draft.tuning[ls] =
                                    draft.tuning[ls].saturating_add(1).clamp(min_off, max_off);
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

            modern_section_header(ui, palette, "Options", None, true);
            modern_checkbox(
                ui,
                palette,
                &mut draft.display_midi_notes,
                "Display MIDI key numbers instead of note names",
            );
            ui.horizontal(|ui| {
                form_label(ui, palette, "When playing, transpose");
                let mut abs_val = draft.transpose_half_steps.unsigned_abs().min(24);
                let mut up = draft.transpose_half_steps > 0;
                let changed_val =
                    modern_number_box(ui, palette, &mut abs_val, 0..=24, px(58.0)).changed();
                form_label(ui, palette, "half-steps");
                let dir_lbl = if up { "up" } else { "down" };
                let mut changed_dir = false;
                modern_combo(ui, palette, (id_prefix, "transpose_dir"), px(74.0), dir_lbl, |ui| {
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
            let slider_w = (ctrl_col_w - px(78.0)).max(120.0);

            egui::Grid::new((id_prefix, "pb"))
                .num_columns(2)
                .spacing([14.0, 12.0])
                .min_col_width(px(104.0))
                .show(ui, |ui| {
                    form_label(ui, palette, "Instrument");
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
                    let prog_items: Vec<(u8, String)> = if is_ch10 {
                        GM_DRUM_KITS
                            .iter()
                            .map(|&(idx, name)| {
                                (idx, format!("{} {idx}: {name}", gm_drum_kit_emoji(idx)))
                            })
                            .collect()
                    } else {
                        GM_INSTRUMENTS
                            .iter()
                            .enumerate()
                            .map(|(idx, name)| {
                                (
                                    idx as u8,
                                    format!("{} {idx}: {name}", gm_instrument_emoji(idx as u8)),
                                )
                            })
                            .collect()
                    };
                    if modern_searchable_combo(
                        ui,
                        palette,
                        (id_prefix, "clean_prog"),
                        ctrl_col_w,
                        format!("{clean_emoji} {}: {clean_name}", draft.clean_program),
                        &mut draft.clean_program,
                        &prog_items,
                    ) {
                        draft.muted_program = draft.clean_program;
                    }
                    ui.end_row();

                    form_label(ui, palette, "Bank");
                    ui.horizontal(|ui| {
                        modern_number_box(ui, palette, &mut draft.midi_bank, 0..=127, px(68.0));
                        if draft.midi_bank == 0 {
                            ui.label(
                                egui::RichText::new("Default")
                                    .size(fs(11.5))
                                    .color(palette.text_muted),
                            );
                        }
                        ui.add_space(18.0);
                        let mut let_notes_ring = !draft.dont_let_ring;
                        if modern_checkbox(ui, palette, &mut let_notes_ring, "Let Notes Ring")
                            .changed()
                        {
                            draft.dont_let_ring = !let_notes_ring;
                        }
                    });
                    ui.end_row();

                    form_label(ui, palette, "Volume");
                    ui.horizontal(|ui| {
                        modern_slider_u8(ui, palette, &mut draft.volume, 0, 127, slider_w);
                        modern_number_box(ui, palette, &mut draft.volume, 0..=127, px(64.0));
                    });
                    ui.end_row();

                    form_label(ui, palette, "Controllers");
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        modern_combo(
                            ui,
                            palette,
                            (id_prefix, "ctrl_sel"),
                            ctrl_col_w,
                            selected_controller.label(),
                            |ui| {
                                for c in [
                                    ControllerChoice::PitchBend,
                                    ControllerChoice::Modulation,
                                    ControllerChoice::Pan,
                                    ControllerChoice::Reverb,
                                    ControllerChoice::Chorus,
                                ] {
                                    ui.selectable_value(selected_controller, c, c.label());
                                }
                            },
                        );
                        let ctrl_slider_w = (ctrl_col_w - px(122.0)).max(110.0);
                        ui.horizontal(|ui| match selected_controller {
                            ControllerChoice::PitchBend => {
                                modern_slider_i16(
                                    ui,
                                    palette,
                                    &mut draft.pitch_bend,
                                    -2400,
                                    2400,
                                    ctrl_slider_w,
                                );
                                modern_number_box(
                                    ui,
                                    palette,
                                    &mut draft.pitch_bend,
                                    -2400..=2400,
                                    px(64.0),
                                );
                                ui.label(
                                    egui::RichText::new("cents")
                                        .size(fs(11.5))
                                        .color(palette.text_muted),
                                );
                            }
                            ControllerChoice::Modulation => {
                                modern_slider_u8(
                                    ui,
                                    palette,
                                    &mut draft.modulation,
                                    0,
                                    127,
                                    ctrl_slider_w,
                                );
                                modern_number_box(
                                    ui,
                                    palette,
                                    &mut draft.modulation,
                                    0..=127,
                                    px(64.0),
                                );
                            }
                            ControllerChoice::Pan => {
                                modern_slider_u8(
                                    ui,
                                    palette,
                                    &mut draft.pan,
                                    0,
                                    127,
                                    ctrl_slider_w,
                                );
                                modern_number_box(ui, palette, &mut draft.pan, 0..=127, px(64.0));
                                ui.label(
                                    egui::RichText::new("64 C")
                                        .size(fs(11.5))
                                        .color(palette.text_muted),
                                );
                            }
                            ControllerChoice::Reverb => {
                                modern_slider_u8(
                                    ui,
                                    palette,
                                    &mut draft.reverb,
                                    0,
                                    127,
                                    ctrl_slider_w,
                                );
                                modern_number_box(ui, palette, &mut draft.reverb, 0..=127, px(64.0));
                            }
                            ControllerChoice::Chorus => {
                                modern_slider_u8(
                                    ui,
                                    palette,
                                    &mut draft.chorus,
                                    0,
                                    127,
                                    ctrl_slider_w,
                                );
                                modern_number_box(ui, palette, &mut draft.chorus, 0..=127, px(64.0));
                            }
                        });
                    });
                    ui.end_row();

                    form_label(ui, palette, "Channel");
                    let ch_lbl = if draft.midi_channel_cfg < 0 {
                        auto_label.clone()
                    } else {
                        format!("Channel {}", draft.midi_channel_cfg + 1)
                    };
                    modern_combo(
                        ui,
                        palette,
                        (id_prefix, "midi_ch"),
                        ctrl_col_w,
                        ch_lbl,
                        |ui| {
                            ui.selectable_value(&mut draft.midi_channel_cfg, -1, &auto_label);
                            for ch in 0..16i8 {
                                ui.selectable_value(
                                    &mut draft.midi_channel_cfg,
                                    ch,
                                    format!("Channel {}", ch + 1),
                                );
                            }
                        },
                    );
                    ui.end_row();
                });

            modern_section_header(
                ui,
                palette,
                ext_label!(" MIDI"),
                Some("Default 127 stays classic .tbt compatible"),
                true,
            );
            ui.add_space(4.0);
            let ext_slider_w = (ctrl_col_w - px(132.0)).max(110.0);
            egui::Grid::new((id_prefix, "ext_pb_grid"))
                .num_columns(2)
                .spacing([14.0, 10.0])
                .min_col_width(px(104.0))
                .show(ui, |ui| {
                    form_label(ui, palette, "Track Volume CC7");
                    ui.horizontal(|ui| {
                        let mut cc7 = draft.initial_cc7.unwrap_or(127);
                        let s_chg = modern_slider_u8(ui, palette, &mut cc7, 0, 127, ext_slider_w)
                            .changed();
                        let d_chg =
                            modern_number_box(ui, palette, &mut cc7, 0..=127, px(64.0)).changed();
                        if s_chg || d_chg {
                            draft.initial_cc7 = if cc7 == 127 { None } else { Some(cc7) };
                        }
                        if cc7 == 127 {
                            ui.label(
                                egui::RichText::new("Default")
                                    .size(fs(11.5))
                                    .color(palette.text_muted),
                            );
                        }
                    });
                    ui.end_row();

                    form_label(ui, palette, "Expression CC11");
                    ui.horizontal(|ui| {
                        let mut cc11 = draft.initial_cc11.unwrap_or(127);
                        let s_chg = modern_slider_u8(ui, palette, &mut cc11, 0, 127, ext_slider_w)
                            .changed();
                        let d_chg =
                            modern_number_box(ui, palette, &mut cc11, 0..=127, px(64.0)).changed();
                        if s_chg || d_chg {
                            draft.initial_cc11 = if cc11 == 127 { None } else { Some(cc11) };
                        }
                        if cc11 == 127 {
                            ui.label(
                                egui::RichText::new("Default")
                                    .size(fs(11.5))
                                    .color(palette.text_muted),
                            );
                        }
                    });
                    ui.end_row();
                });
        }
    });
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
        .min_col_width(px(170.0))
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
    draft.midi_import_stop_gap_spaces = draft.midi_import_stop_gap_spaces.clamp(1, 3);
    draft.preview_note_duration_ms = draft.preview_note_duration_ms.clamp(100, 5000);
    draft.midi_import_try_user_tunings =
        draft.midi_import_user_tuning_mode != MidiImportUserTuningMode::Off;

    draft.recent_files = options.recent_files.clone();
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
    let pal = ThemePalette::from_colors(colors);
    let mut style = (*ctx.style()).clone();
    let mut visuals = if pal.is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    visuals.panel_fill = pal.bg;
    visuals.window_fill = pal.bg;
    visuals.extreme_bg_color = pal.input_bg;
    visuals.faint_bg_color = pal.surface;
    visuals.window_stroke = egui::Stroke::new(1.0_f32, pal.border);
    visuals.window_corner_radius = egui::CornerRadius::same(5);
    visuals.menu_corner_radius = egui::CornerRadius::same(5);
    visuals.window_shadow = pal.window_shadow();
    visuals.popup_shadow = pal.popup_shadow();

    visuals.widgets.noninteractive.bg_fill = pal.surface;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, pal.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = pal.surface;
    visuals.widgets.inactive.weak_bg_fill = pal.surface;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = pal.accent_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.header_bg;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, pal.border_hover);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = pal.accent;
    visuals.widgets.active.weak_bg_fill = pal.accent;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.2_f32, pal.accent);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.4_f32, pal.accent_fg);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = pal.surface;
    visuals.widgets.open.weak_bg_fill = pal.surface;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, pal.text);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(4);

    visuals.selection.bg_fill = pal.accent;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, pal.accent_fg);

    style.spacing.item_spacing = egui::Vec2::new(6.0, 4.0);
    style.spacing.button_padding = egui::Vec2::new(8.0, 3.0);
    style.spacing.window_margin = egui::Margin::same(10);
    style.spacing.menu_margin = egui::Margin::same(5);
    style.spacing.interact_size.y = 20.0;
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
    super::mac_widgets::set_accent(ctx, accent);
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, RawInput};

    /// Runs dialogs headlessly: egui then draws native windows inline.
    struct Harness {
        ctx: Context,
        dialog: ActiveDialog,
        editor: EditorState,
        options: AppOptions,
        midi: MidiEngine,
        scroll: CanvasScrollState,
    }

    impl Harness {
        fn new(dialog: ActiveDialog) -> Self {
            let mut editor = EditorState::new();
            editor.song = crate::model::Song::blank(16, 1);
            let mut h = Self {
                ctx: Context::default(),
                dialog,
                editor,
                options: AppOptions::default(),
                midi: MidiEngine::new(),
                scroll: CanvasScrollState::default(),
            };
            h.frame(vec![]);
            h.frame(vec![]);
            h
        }

        fn frame(&mut self, events: Vec<Event>) {
            let ctx = self.ctx.clone();
            let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                if matches!(self.dialog, ActiveDialog::None) {
                    return;
                }
                crate::ui::mac_dialog::show(ctx, "test", |ctx| {
                    render_active_dialog(
                        ctx,
                        &mut self.dialog,
                        &mut self.editor,
                        &mut self.options,
                        &mut self.midi,
                        &mut self.scroll,
                        None,
                        &mut crate::ui::LogoAnim::default(),
                    );
                });
            });
        }

        fn key(&mut self, key: Key, pressed: bool) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }

        fn press(&mut self, key: Key) {
            self.key(key, true);
            self.key(key, false);
        }

        fn type_text(&mut self, text: &str) {
            self.frame(vec![Event::Text(text.to_string())]);
        }

        fn open(&self) -> bool {
            !matches!(self.dialog, ActiveDialog::None)
        }
    }

    fn track_effects(initial_focus: TrackEffectFocus) -> ActiveDialog {
        ActiveDialog::TrackEffects {
            initial_focus,
            track_idx: 0,
            space_idx: 0,
            en_tempo: false,
            tempo_val: 120,
            tap_open: false,
            last_tap: None,
            tap_intervals: Vec::new(),
            en_instr: false,
            prog_val: 27,
            let_ring: true,
            use_bank: false,
            bank_val: 0,
            en_volume: true,
            vol_val: 96,
            stroke_down: false,
            stroke_up: false,
            en_pitch_bend: false,
            pb_val: 0,
            en_modulation: false,
            mod_val: 0,
            en_pan: false,
            pan_val: 64,
            en_reverb: false,
            reverb_val: 0,
            en_chorus: false,
            chorus_val: 0,
            en_ext_cc7: false,
            ext_cc7_val: 127,
            en_ext_cc11: false,
            ext_cc11_val: 127,
            en_ext_delay: false,
            ext_delay_val: Default::default(),
            en_ext_title: false,
            ext_title_val: String::new(),
            en_ext_color: false,
            ext_color_val: String::new(),
        }
    }

    fn effect(h: &Harness, id: u16) -> Option<u16> {
        let list = h.editor.song.tracks[0].track_effects.get(&0)?;
        list.iter().find(|e| e.id == id).map(|e| e.value)
    }

    #[test]
    fn return_accepts_track_effects() {
        let mut h = Harness::new(track_effects(TrackEffectFocus::None));
        h.press(Key::Enter);
        assert!(!h.open());
        assert_eq!(effect(&h, track_fx::VOLUME), Some(96));
    }

    #[test]
    fn return_keeps_the_number_being_typed() {
        let mut h = Harness::new(track_effects(TrackEffectFocus::Volume));
        h.type_text("55");
        h.press(Key::Enter);
        assert!(!h.open());
        assert_eq!(effect(&h, track_fx::VOLUME), Some(55));
    }

    #[test]
    fn return_in_an_open_list_picks_first() {
        let mut h = Harness::new(track_effects(TrackEffectFocus::Instrument));
        h.press(Key::Space);
        assert!(h.ctx.memory(|m| m.any_popup_open()));
        h.type_text("violin");
        h.press(Key::Enter);
        assert!(h.open());
        h.press(Key::Enter);
        assert!(!h.open());
        assert_eq!(effect(&h, track_fx::INSTRUMENT), Some(40));
    }

    #[test]
    fn return_on_cancel_cancels() {
        let mut h = Harness::new(track_effects(TrackEffectFocus::None));
        // Cancel is the last control, so Shift-Tab reaches it first.
        let tab = Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        };
        h.frame(vec![tab]);
        h.frame(vec![]);
        h.press(Key::Enter);
        assert!(!h.open());
        assert_eq!(effect(&h, track_fx::VOLUME), None);
    }

    #[test]
    fn holding_return_confirms_only_one_dialog() {
        let mut h = Harness::new(ActiveDialog::Error("First".into()));
        h.key(Key::Enter, true);
        assert!(!h.open());
        // The next dialog is a new window, which never saw the key go down.
        h.ctx.input_mut(|i| i.keys_down.clear());
        h.dialog = ActiveDialog::Error("Second".into());
        h.key(Key::Enter, true);
        assert!(h.open());
        h.key(Key::Enter, false);
        h.press(Key::Enter);
        assert!(!h.open());
    }

    #[test]
    fn return_accepts_other_dialogs() {
        let mut h = Harness::new(ActiveDialog::Error("Test".into()));
        h.press(Key::Enter);
        assert!(!h.open());
        let mut h = Harness::new(ActiveDialog::GoToBar { bar: 2 });
        h.press(Key::Enter);
        assert!(!h.open());
    }
}
