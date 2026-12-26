pub mod canvas;
pub mod dialogs;
#[cfg(target_os = "macos")]
pub mod mac_dialog;
#[cfg(target_os = "macos")]
pub mod mac_menu;
#[cfg(target_os = "macos")]
pub mod mac_widgets;
pub mod widgets;

use crate::editor::{EditorState, FadeShape, MidiExistingPlacement, PastePrep, PlayWhileEditingMode};
use crate::ipc::{bring_app_to_foreground, IpcCommand, IpcPrimaryHandle};
#[cfg(target_os = "macos")]
use crate::midi::{MidiEngine, BUILTIN_SYNTH_PORT_NAME};
#[cfg(not(target_os = "macos"))]
use crate::midi::{MidiEngine, PlaybackShared, RSYNTH_PIPE_PORT_NAME};
use crate::midi2tab::{
    convert_smf_to_song, inspect_smf_tracks, ConversionStatus, MidiImportSettings, MAX_RABIT_TRACKS,
};
use crate::model::{
    string_effect_from_char, track_fx, track_instrument_emoji, track_instrument_name,
    InstrumentKind, Song, Track, MUTED_STRING, STOPPED_STRING, STRING_EFFECTS,
};
use crate::musicxml_export::{suggest_track_mode, MusicXmlClef};
use crate::rbt_ext::IntegrityStatus;
use crate::tbt::{dump_tbt_debug_report, export_ascii_text, parse_tbt_file, write_tbt_file};
use crate::theme::{AppOptions, ThemeColors};
use canvas::{render_tab_canvas, CanvasAction, CanvasScrollState};
use dialogs::{
    apply_theme_to_egui, match_tuning_preset_name, render_active_dialog, ActiveDialog, AtrMode,
    ControllerChoice, DialogAction, HelperTab, ImportMidiRow, ImportMidiState, ImportRowDest,
    OptionsTab, SkillsDialogState, TrackEffectFocus, TrackPropTab, TuningNoteUpdateMode,
};
use egui::{
    Align, Align2, Color32, Context, CornerRadius, Event, FontId, Key, Layout, Pos2, Rect, Sense,
    Stroke, StrokeKind, Vec2,
};
use egui_phosphor::regular as icon;
use midly::Smf;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct TabDocument {
    id: u64,
    editor: EditorState,
    scroll: CanvasScrollState,
    title_fallback: Option<String>,
    highlight_until: Option<Instant>,
}

impl TabDocument {
    fn new(id: u64) -> Self {
        Self {
            id,
            editor: EditorState::new(),
            scroll: CanvasScrollState::default(),
            title_fallback: None,
            highlight_until: None,
        }
    }

    fn base_name(&self) -> String {
        if let Some(path) = &self.editor.file_path {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_string())
        } else if !self.editor.song.metadata.title.trim().is_empty() {
            self.editor.song.metadata.title.trim().to_string()
        } else if let Some(fallback) = &self.title_fallback {
            fallback.clone()
        } else {
            "Untitled".to_string()
        }
    }

    fn display_name(&self) -> String {
        let base = self.base_name();
        if self.editor.dirty {
            format!("{base} *")
        } else {
            base
        }
    }

    fn first_track_emoji(&self) -> &'static str {
        let ch_map = self.editor.song.compute_midi_channel_map();
        if let Some(tr) = self.editor.song.tracks.first() {
            let is_ch10 = ch_map.first().copied() == Some(9);
            track_instrument_emoji(tr, is_ch10)
        } else {
            "🎵"
        }
    }
}

pub struct RabitApp {
    tabs: Vec<TabDocument>,
    active_tab: usize,
    next_tab_id: u64,
    tab_scroll_offset: f32,
    ensure_active_tab_visible: bool,
    dragging_tab: Option<usize>,
    pub options: AppOptions,
    pub midi: MidiEngine,
    pub dialog: ActiveDialog,
    pub logo_tex: Option<egui::TextureHandle>,
    pub logo_anim: LogoAnim,
    last_theme_name: String,
    last_window_title: String,
    status_time_cache: Option<((u64, u64, u64, bool, u16), (u64, u64, u16))>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    live_time_cache: Option<((u64, u64, usize, bool), u64)>,
    status_notice_cache: Option<(String, Instant)>,
    toolbar_show_initial_tempo: bool,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    last_modern_toolbar: bool,
    playback_tab_id: Option<u64>,
    playback_mode_all: Option<bool>,
    playback_start_pos: Option<(usize, usize)>,
    was_playing: bool,
    allow_close: bool,
    #[allow(dead_code)]
    win_v_was_down: bool,
    #[allow(dead_code)]
    win_ins_was_down: bool,
    #[allow(dead_code)]
    win_del_was_down: bool,
    pending_tab_cycle: i8,
    paste_event_suppress_until: Option<Instant>,
    _ipc_handle: Option<IpcPrimaryHandle>,
    ipc_rx: Option<mpsc::Receiver<IpcCommand>>,
    #[cfg(target_os = "macos")]
    native_menu: Option<mac_menu::NativeMenu>,
}

impl RabitApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cli_paths: Vec<PathBuf>,
        mut ipc_handle: Option<IpcPrimaryHandle>,
    ) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        register_windows_emoji_fonts(&mut fonts);
        #[cfg(target_os = "macos")]
        register_mac_fonts(&mut fonts);
        cc.egui_ctx.set_fonts(fonts);

        let options = AppOptions::load();
        apply_theme_to_egui(&cc.egui_ctx, &options.active_colors());

        let mut midi = MidiEngine::new();
        let _ = midi.open_port(&options.preferred_midi_port);

        let logo_tex = load_logo_texture(&cc.egui_ctx);
        let ipc_rx = ipc_handle.as_mut().map(|h| {
            let (_dummy_tx, dummy_rx) = mpsc::channel();
            std::mem::replace(&mut h.rx, dummy_rx)
        });

        let mut app = Self {
            tabs: vec![TabDocument::new(1)],
            active_tab: 0,
            next_tab_id: 2,
            tab_scroll_offset: 0.0,
            ensure_active_tab_visible: false,
            dragging_tab: None,
            last_theme_name: options.active_theme_name.clone(),
            last_window_title: String::new(),
            status_time_cache: None,
            live_time_cache: None,
            status_notice_cache: None,
            toolbar_show_initial_tempo: false,
            last_modern_toolbar: options.modern_toolbar,
            playback_tab_id: None,
            playback_mode_all: None,
            playback_start_pos: None,
            was_playing: false,
            allow_close: false,
            win_v_was_down: false,
            win_ins_was_down: false,
            win_del_was_down: false,
            pending_tab_cycle: 0,
            paste_event_suppress_until: None,
            options,
            midi,
            dialog: ActiveDialog::None,
            logo_tex,
            logo_anim: LogoAnim::default(),
            _ipc_handle: ipc_handle,
            ipc_rx,
            #[cfg(target_os = "macos")]
            native_menu: Some(mac_menu::NativeMenu::install(&cc.egui_ctx)),
        };

        for p in cli_paths {
            app.open_path(p);
        }

        app
    }

    fn current_doc(&self) -> &TabDocument {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    fn current_doc_mut(&mut self) -> &mut TabDocument {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    fn current_editor(&self) -> &EditorState {
        &self.current_doc().editor
    }

    fn current_editor_mut(&mut self) -> &mut EditorState {
        &mut self.current_doc_mut().editor
    }

    fn cached_cursor_timing(&mut self) -> (u64, u64, u16) {
        let doc = &self.tabs[self.active_tab];
        let tab_id = doc.id;
        let ed = &doc.editor;
        let exact_plain = ed
            .current_track()
            .map_or(0.0, |t| t.track_space_to_plain_exact(ed.cursor.space_idx));
        let key = (
            tab_id,
            ed.song_revision,
            exact_plain.to_bits(),
            ed.ignore_repeats_on_playback,
            ed.song.initial_tempo,
        );
        if let Some((cached_key, vals)) = self.status_time_cache {
            if cached_key == key {
                return vals;
            }
        }
        let cur_ms = ed
            .song
            .time_at_cursor_ms(exact_plain, ed.ignore_repeats_on_playback);
        let dur_ms = ed.song.song_duration_ms(ed.ignore_repeats_on_playback);
        let tempo = ed
            .song
            .tempo_at_cursor(exact_plain, ed.ignore_repeats_on_playback);
        let vals = (cur_ms, dur_ms, tempo);
        self.status_time_cache = Some((key, vals));
        vals
    }

    #[cfg(not(target_os = "macos"))]
    fn cached_playback_time_ms(&mut self, plain_space: usize) -> u64 {
        let doc = &self.tabs[self.active_tab];
        let tab_id = doc.id;
        let ed = &doc.editor;
        let key = (
            tab_id,
            ed.song_revision,
            plain_space,
            ed.ignore_repeats_on_playback,
        );
        if let Some((cached_key, ms)) = self.live_time_cache {
            if cached_key == key {
                return ms;
            }
        }
        let ms = ed
            .song
            .time_at_cursor_ms(plain_space as f64, ed.ignore_repeats_on_playback);
        self.live_time_cache = Some((key, ms));
        ms
    }

    fn normalize_path_key(path: &Path) -> String {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| {
            if path.is_absolute() {
                path.to_path_buf()
            } else if let Ok(cwd) = std::env::current_dir() {
                cwd.join(path)
            } else {
                path.to_path_buf()
            }
        });
        let raw = resolved.to_string_lossy();
        let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        #[cfg(target_os = "windows")]
        {
            clean.replace('/', "\\").to_ascii_lowercase()
        }
        #[cfg(not(target_os = "windows"))]
        {
            clean.to_string()
        }
    }

    fn open_loaded_song(
        &mut self,
        song: Song,
        file_path: Option<PathBuf>,
        title_fallback: Option<String>,
        notice: String,
    ) {
        let ext_status = song.ext_integrity_status;
        let ext_warnings = song.ext_warnings.clone();
        let notice = if ext_status != IntegrityStatus::Modified && !ext_warnings.is_empty() {
            format!("{notice} ({})", ext_warnings.join("; "))
        } else {
            notice
        };
        if self.tabs.len() == 1
            && !self.tabs[0].editor.dirty
            && self.tabs[0].editor.file_path.is_none()
            && self.tabs[0].editor.song.is_effectively_blank()
        {
            self.stop_playback_now(false);
            self.tabs[0].editor.load_song(song, file_path);
            self.tabs[0].scroll = CanvasScrollState::default();
            self.tabs[0].scroll.scroll_to_cursor = true;
            self.tabs[0].title_fallback = title_fallback;
            self.tabs[0].highlight_until = None;
            self.tabs[0].editor.status_notice = Some(notice);
            self.active_tab = 0;
        } else {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            let mut doc = TabDocument::new(id);
            doc.editor.load_song(song, file_path);
            doc.scroll.scroll_to_cursor = true;
            doc.title_fallback = title_fallback;
            doc.highlight_until = Some(Instant::now() + Duration::from_millis(900));
            doc.editor.status_notice = Some(notice);
            self.tabs.push(doc);
            self.active_tab = self.tabs.len() - 1;
            self.ensure_active_tab_visible = true;
        }
        if ext_status == IntegrityStatus::Modified {
            self.dialog = ActiveDialog::ExtIntegrityWarning {
                warning_lines: ext_warnings,
            };
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        let key = Self::normalize_path_key(&path);
        if let Some(existing_idx) = self.tabs.iter().position(|t| {
            t.editor
                .file_path
                .as_ref()
                .is_some_and(|p| Self::normalize_path_key(p) == key)
        }) {
            self.active_tab = existing_idx;
            self.ensure_active_tab_visible = true;
            self.tabs[existing_idx].highlight_until =
                Some(Instant::now() + Duration::from_millis(1200));
            let name = self.tabs[existing_idx].base_name();
            self.tabs[existing_idx].editor.status_notice =
                Some(format!("Switched to already-open {name}"));
            return;
        }

        match std::fs::read(&path) {
            Ok(bytes) => {
                let dbg_path = if self.options.debug {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "opened".to_string());
                    let report = dump_tbt_debug_report(&bytes, &path.display().to_string());
                    AppOptions::write_debug_report("open", &stem, &report)
                } else {
                    None
                };

                match parse_tbt_file(&bytes) {
                    Ok(song) => {
                        self.options.record_recent_file(&path);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let notice = match dbg_path {
                            Some(dp) => format!("Opened {name} | Debug: {}", dp.display()),
                            None => format!("Opened {name}"),
                        };
                        self.open_loaded_song(song, Some(path), None, notice);
                    }
                    Err(e) => {
                        self.current_editor_mut().status_notice = Some(match dbg_path {
                            Some(dp) => format!("{e} | Debug: {}", dp.display()),
                            None => e,
                        });
                    }
                }
            }
            Err(e) => {
                self.current_editor_mut().status_notice =
                    Some(format!("Could not read {}: {e}", path.display()));
            }
        }
    }

    fn open_embedded_song(&mut self, sample_idx: usize) {
        let Some(&(rel_name, bytes)) = crate::embedded_songs::EMBEDDED_TBTS.get(sample_idx) else {
            self.dialog = ActiveDialog::Error("Embedded sample song not found.".to_string());
            return;
        };
        let display_stem = Path::new(rel_name)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| rel_name.to_string());
        match parse_tbt_file(bytes) {
            Ok(song) => {
                let notice = format!("Opened sample song: {display_stem}");
                self.open_loaded_song(song, None, Some(display_stem), notice);
            }
            Err(e) => {
                self.dialog = ActiveDialog::Error(format!("Failed to parse {display_stem}: {e}"));
            }
        }
    }

    fn create_new_song_tab(&mut self, spaces_per_bar: usize, num_bars: usize, tempo: u16) {
        if self.tabs.len() == 1
            && !self.tabs[0].editor.dirty
            && self.tabs[0].editor.file_path.is_none()
            && self.tabs[0].editor.song.is_effectively_blank()
        {
            self.stop_playback_now(false);
            self.tabs[0].editor.new_blank_song(spaces_per_bar, num_bars, tempo);
            self.tabs[0].title_fallback = None;
            self.tabs[0].scroll = CanvasScrollState::default();
            self.tabs[0].scroll.scroll_to_cursor = true;
            self.active_tab = 0;
        } else {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            let mut doc = TabDocument::new(id);
            doc.editor.new_blank_song(spaces_per_bar, num_bars, tempo);
            doc.scroll.scroll_to_cursor = true;
            doc.highlight_until = Some(Instant::now() + Duration::from_millis(800));
            self.tabs.push(doc);
            self.active_tab = self.tabs.len() - 1;
            self.ensure_active_tab_visible = true;
        }
    }

    fn open_tbt_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("TabIt Files", &["tbt"])
            .pick_file()
        {
            self.open_path(path);
        }
    }

    fn classify_dropped_file(path: &Path) -> Option<bool> {
        // Returns Some(false) for .tbt, Some(true) for .mid/.midi, None for unsupported
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())?;
        match ext.as_str() {
            "tbt" => Some(false),
            "mid" | "midi" => Some(true),
            _ => None,
        }
    }

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        bring_app_to_foreground(ctx);

        let mut tbt_paths = Vec::new();
        let mut midi_paths = Vec::new();
        let mut unsupported_count = 0usize;

        for file in dropped {
            let Some(path) = file.path else {
                unsupported_count += 1;
                continue;
            };
            match Self::classify_dropped_file(&path) {
                Some(false) => tbt_paths.push(path),
                Some(true) => midi_paths.push(path),
                None => unsupported_count += 1,
            }
        }

        let had_supported = !tbt_paths.is_empty() || !midi_paths.is_empty();
        for path in tbt_paths {
            self.open_path(path);
        }

        if let Some(midi_path) = midi_paths.first().cloned() {
            if !matches!(self.dialog, ActiveDialog::Error(_)) {
                let file_name = midi_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "MIDI file".to_string());
                self.dialog = ActiveDialog::ConfirmDroppedMidi {
                    path: midi_path,
                    file_name,
                };
            }
            if midi_paths.len() > 1 {
                self.current_editor_mut().status_notice = Some(format!(
                    "Dropped {} MIDI files; prompting for the first one.",
                    midi_paths.len()
                ));
            }
        } else if !had_supported && unsupported_count > 0 {
            self.current_editor_mut().status_notice = Some(
                "Unsupported file type. Drop a .tbt, .mid, or .midi file.".to_string(),
            );
        }
    }

    fn render_drop_overlay(&self, ctx: &Context) {
        let hovered = ctx.input(|i| i.raw.hovered_files.clone());
        if hovered.is_empty() {
            return;
        }

        let mut has_tbt = false;
        let mut has_midi = false;
        let mut has_unknown = false;
        let mut has_unsupported = false;

        for file in &hovered {
            match file.path.as_deref() {
                Some(path) => match Self::classify_dropped_file(path) {
                    Some(false) => has_tbt = true,
                    Some(true) => has_midi = true,
                    None => has_unsupported = true,
                },
                None => has_unknown = true,
            }
        }

        let colors = self.options.active_colors();
        let bg_chrome = ThemeColors::c(colors.chrome_bg);
        let surface = ThemeColors::c(colors.chrome_surface);
        let accent_c = ThemeColors::c(colors.accent);
        let text_fg = ThemeColors::c(colors.chrome_text);
        let muted_fg = ThemeColors::contrast_fg_muted(colors.chrome_surface);
        let warn_c = Color32::from_rgb(245, 158, 11);

        let (glyph, title, subtitle, tint) = if has_tbt && has_midi {
            (
                icon::FOLDER_OPEN,
                "Drop files to open or import",
                ".tbt opens directly; .mid/.midi prompts where to import",
                accent_c,
            )
        } else if has_tbt {
            (
                icon::FOLDER_OPEN,
                "Drop .tbt file to open",
                "Opens in a new tab or switches if already open",
                accent_c,
            )
        } else if has_midi {
            (
                icon::MUSIC_NOTES,
                "Drop MIDI file to import",
                "Choose whether to import as a new song or into the current song",
                accent_c,
            )
        } else if has_unknown {
            (
                icon::FOLDER_OPEN,
                "Drop file to open or import",
                "Supports .tbt, .mid, and .midi files",
                accent_c,
            )
        } else if has_unsupported {
            (
                icon::WARNING,
                "Unsupported file type",
                "Drop a .tbt, .mid, or .midi file",
                warn_c,
            )
        } else {
            return;
        };

        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("rabit_drop_overlay"),
        ));
        painter.rect_filled(
            screen,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(bg_chrome.r(), bg_chrome.g(), bg_chrome.b(), 196),
        );
        painter.rect_stroke(
            screen.shrink(14.0),
            CornerRadius::same(12),
            Stroke::new(2.0_f32, tint),
            StrokeKind::Inside,
        );

        let card = Rect::from_center_size(screen.center(), Vec2::new(410.0, 128.0));
        painter.rect_filled(card, CornerRadius::same(12), surface);
        painter.rect_stroke(
            card,
            CornerRadius::same(12),
            Stroke::new(1.5_f32, tint),
            StrokeKind::Inside,
        );
        painter.text(
            Pos2::new(card.center().x, card.top() + 34.0),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(28.0),
            tint,
        );
        painter.text(
            Pos2::new(card.center().x, card.top() + 70.0),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(17.0),
            text_fg,
        );
        painter.text(
            Pos2::new(card.center().x, card.top() + 97.0),
            Align2::CENTER_CENTER,
            subtitle,
            FontId::proportional(12.0),
            muted_fg,
        );
    }

    fn import_midi_as_new_song(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("MIDI Files", &["mid", "midi"])
            .pick_file()
        else {
            return;
        };
        self.import_midi_as_new_song_from_path(path);
    }

    fn import_midi_as_new_song_from_path(&mut self, path: PathBuf) {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.dialog =
                    ActiveDialog::Error(format!("Could not read {}: {e}", path.display()));
                return;
            }
        };
        let smf = match Smf::parse(&bytes) {
            Ok(s) => s,
            Err(e) => {
                self.dialog = ActiveDialog::Error(format!("Failed to parse MIDI file: {e}"));
                return;
            }
        };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "imported.mid".to_string());
        let title_stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Imported MIDI".to_string());

        let import_settings = MidiImportSettings::from_options(&self.options);
        match convert_smf_to_song(&smf, &title_stem, &import_settings) {
            Ok(out) => {
                let notice = format!("Imported MIDI: {file_name}");
                self.open_loaded_song(out.song, None, Some(title_stem), notice);
                if out.status != ConversionStatus::Success
                    || out.out_of_bounds_count > 0
                    || out.discarded_count > 0
                    || !out.details.is_empty()
                {
                    self.dialog = ActiveDialog::ConversionWarning {
                        title: "MIDI Import Notice".to_string(),
                        out_of_bounds_count: out.out_of_bounds_count,
                        discarded_count: out.discarded_count,
                        details: out.details,
                    };
                }
            }
            Err(e) => {
                self.dialog = ActiveDialog::Error(e);
            }
        }
    }

    fn import_midi_to_current_song(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("MIDI Files", &["mid", "midi"])
            .pick_file()
        else {
            return;
        };
        self.import_midi_to_current_song_from_path(path);
    }

    fn import_midi_to_current_song_from_path(&mut self, path: PathBuf) {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.dialog =
                    ActiveDialog::Error(format!("Could not read {}: {e}", path.display()));
                return;
            }
        };
        let smf = match Smf::parse(&bytes) {
            Ok(s) => s,
            Err(e) => {
                self.dialog = ActiveDialog::Error(format!("Failed to parse MIDI file: {e}"));
                return;
            }
        };
        let infos = inspect_smf_tracks(&smf);
        if infos.is_empty() {
            self.dialog = ActiveDialog::Error(
                "This MIDI file does not contain any playable note events.".to_string(),
            );
            return;
        }
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "MIDI File".to_string());
        let rows = infos
            .into_iter()
            .map(|info| ImportMidiRow {
                info,
                checked: false,
                dest: ImportRowDest::Nothing,
                import_fx: false,
                new_track: None,
            })
            .collect();

        self.dialog = ActiveDialog::ImportMidi(ImportMidiState {
            file_name,
            raw_bytes: bytes,
            rows,
            existing_placement: MidiExistingPlacement::ReplaceFromStart,
            editing_new_track: None,
            conflict_flash: None,
        });
    }

    fn trigger_paste(&mut self) {
        match self.current_editor().prepare_paste() {
            PastePrep::Empty => {
                self.current_editor_mut().status_notice = Some("Clipboard is empty.".to_string());
            }
            PastePrep::Direct => {
                self.current_editor_mut().paste_raw();
            }
            PastePrep::MismatchPrompt => {
                self.dialog = ActiveDialog::PasteMismatchConfirm;
            }
        }
    }

    fn dirty_tab_indices(&self) -> Vec<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| if t.editor.dirty { Some(i) } else { None })
            .collect()
    }

    fn request_close_tab(&mut self, idx: usize) {
        let Some(doc) = self.tabs.get(idx) else {
            return;
        };
        if doc.editor.dirty {
            self.active_tab = idx;
            self.dialog = ActiveDialog::ConfirmCloseTab {
                tab_idx: idx,
                doc_name: doc.base_name(),
            };
        } else {
            self.force_close_tab(idx);
        }
    }

    fn force_close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if Some(self.tabs[idx].id) == self.playback_tab_id {
            self.stop_playback_now(false);
        }
        if self.tabs.len() <= 1 {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            self.tabs[0] = TabDocument::new(id);
            self.active_tab = 0;
            return;
        }
        self.tabs.remove(idx);
        if self.active_tab > idx {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    fn close_other_tabs(&mut self, keep_idx: usize) {
        if keep_idx >= self.tabs.len() {
            return;
        }
        let keep_id = self.tabs[keep_idx].id;
        for i in (0..self.tabs.len()).rev() {
            if self.tabs[i].id != keep_id && !self.tabs[i].editor.dirty {
                if Some(self.tabs[i].id) == self.playback_tab_id {
                    self.stop_playback_now(false);
                }
                self.tabs.remove(i);
            }
        }
        if let Some(new_keep) = self.tabs.iter().position(|t| t.id == keep_id) {
            self.active_tab = new_keep;
        } else {
            self.active_tab = 0;
        }
        if let Some(dirty_other) = self
            .tabs
            .iter()
            .enumerate()
            .find(|(_, t)| t.id != keep_id && t.editor.dirty)
            .map(|(i, _)| i)
        {
            self.active_tab = dirty_other;
            self.dialog = ActiveDialog::ConfirmCloseTab {
                tab_idx: dirty_other,
                doc_name: self.tabs[dirty_other].base_name(),
            };
        }
    }

    fn request_exit(&mut self, ctx: &Context) {
        let dirty = self.dirty_tab_indices();
        if !self.allow_close && !dirty.is_empty() {
            let first = dirty[0];
            self.active_tab = first;
            self.dialog = ActiveDialog::ConfirmExit {
                doc_name: self.tabs[first].base_name(),
                dirty_count: dirty.len(),
            };
        } else {
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn save_tab_at(&mut self, idx: usize, save_as: bool) -> bool {
        let Some(doc) = self.tabs.get(idx) else {
            return false;
        };
        let target = if save_as || doc.editor.file_path.is_none() {
            let default_name = if let Some(p) = &doc.editor.file_path {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "untitled.tbt".to_string())
            } else if !doc.editor.song.metadata.title.trim().is_empty() {
                format!("{}.tbt", doc.editor.song.metadata.title.trim())
            } else if let Some(fallback) = &doc.title_fallback {
                if fallback.to_ascii_lowercase().ends_with(".tbt") {
                    fallback.clone()
                } else {
                    format!("{fallback}.tbt")
                }
            } else {
                "untitled.tbt".to_string()
            };
            rfd::FileDialog::new()
                .add_filter("TabIt Files", &["tbt"])
                .set_file_name(&default_name)
                .save_file()
        } else {
            doc.editor.file_path.clone()
        };

        let Some(path) = target else {
            return false;
        };
        let write_res = write_tbt_file(&self.tabs[idx].editor.song);
        match write_res {
            Ok(bytes) => {
                let dbg_path = if self.options.debug {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "saved".to_string());
                    let report = dump_tbt_debug_report(&bytes, &path.display().to_string());
                    AppOptions::write_debug_report("save", &stem, &report)
                } else {
                    None
                };
                match std::fs::write(&path, bytes) {
                    Ok(_) => {
                        self.tabs[idx].editor.file_path = Some(path.clone());
                        self.tabs[idx].editor.dirty = false;
                        self.tabs[idx].title_fallback = None;
                        self.options.record_recent_file(&path);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.tabs[idx].editor.status_notice = Some(match dbg_path {
                            Some(dp) => format!("Saved {name} | Debug: {}", dp.display()),
                            None => format!("Saved {name}"),
                        });
                        true
                    }
                    Err(e) => {
                        self.tabs[idx].editor.status_notice = Some(format!("Write error: {e}"));
                        false
                    }
                }
            }
            Err(e) => {
                self.tabs[idx].editor.status_notice = Some(e);
                false
            }
        }
    }

    fn save_tbt(&mut self, save_as: bool) {
        let idx = self.active_tab;
        let _ = self.save_tab_at(idx, save_as);
    }

    fn save_all_tabs(&mut self) {
        let mut saved_count = 0usize;
        for i in 0..self.tabs.len() {
            if self.tabs[i].editor.dirty {
                if self.save_tab_at(i, false) {
                    saved_count += 1;
                } else {
                    break;
                }
            }
        }
        let msg = if saved_count == 0 {
            "All open documents are already up to date.".to_string()
        } else {
            format!("Saved {saved_count} modified document(s).")
        };
        self.current_editor_mut().status_notice = Some(msg);
    }

    fn open_track_properties(&mut self, track_idx: usize) {
        let opts = &self.options;
        let editor = &self.current_doc().editor;
        if let Some(tr) = editor.song.tracks.get(track_idx) {
            let matched = match_tuning_preset_name(opts, tr);
            self.dialog = ActiveDialog::TrackProperties {
                track_idx,
                is_new_track: false,
                tab: TrackPropTab::Main,
                draft: tr.clone(),
                selected_preset: matched,
                selected_controller: ControllerChoice::PitchBend,
                save_as_open: false,
                save_as_name: String::new(),
                note_update_mode: TuningNoteUpdateMode::Keep,
                tuning_error: None,
            };
        }
    }

    fn open_add_track_dialog(&mut self) {
        if self.current_editor().song.tracks.len() >= MAX_RABIT_TRACKS {
            self.dialog = ActiveDialog::Error(format!(
                "Maximum of {MAX_RABIT_TRACKS} tracks reached."
            ));
            return;
        }
        let kind = InstrumentKind::Guitar6;
        let space_count = self
            .current_editor()
            .song
            .tracks
            .first()
            .map_or(self.current_editor().song.plain_space_count, |t| t.spaces.len());
        let mut draft = Track::new(kind, space_count, 0);
        draft.tuning = self.options.default_tuning_for(kind);
        let matched = match_tuning_preset_name(&self.options, &draft);
        self.dialog = ActiveDialog::TrackProperties {
            track_idx: self.current_editor().song.tracks.len(),
            is_new_track: true,
            tab: TrackPropTab::Main,
            draft,
            selected_preset: matched,
            selected_controller: ControllerChoice::PitchBend,
            save_as_open: false,
            save_as_name: String::new(),
            note_update_mode: TuningNoteUpdateMode::Keep,
            tuning_error: None,
        };
    }

    fn open_title_comments_dialog(&mut self) {
        let (meta, sections, bpm_decimal_text, cursor_plain) = {
            let editor = self.current_editor();
            let cursor_plain = editor
                .current_track()
                .map_or(0, |t| t.track_space_to_plain(editor.cursor.space_idx));
            let bpm_decimal_text = editor
                .song
                .metadata
                .ext_meta
                .bpm_decimal
                .map(|v| format!("{v}"))
                .unwrap_or_default();
            (
                editor.song.metadata.clone(),
                editor.song.sections.clone(),
                bpm_decimal_text,
                cursor_plain,
            )
        };
        self.dialog = ActiveDialog::TitleComments {
            meta,
            sections,
            bpm_decimal_text,
            new_section_name: String::new(),
            new_section_space: cursor_plain,
            new_section_color: String::new(),
        };
    }

    fn open_atr_dialog(&mut self) {
        if self.current_editor().selection.is_none() {
            self.current_editor_mut().status_notice =
                Some("Select at least 1 space first to create an Alternate-Time Region.".to_string());
            return;
        }
        self.dialog = ActiveDialog::Atr {
            mode: AtrMode::Triplet,
            custom_num: 3,
            custom_den: 2,
        };
    }

    pub(super) fn handle_repeat_close_action(&mut self) {
        let state = self.current_editor().cursor_close_repeat_bar();
        match state {
            None => {
                self.current_editor_mut().status_notice =
                    Some("No bar line after cursor. Add a bar line first.".to_string());
            }
            Some((_pos, true, _cnt)) => {
                self.current_editor_mut().set_close_repeat(None);
            }
            Some((_pos, false, _cnt)) => {
                self.dialog = ActiveDialog::RepeatClose { count: 1 };
            }
        }
    }

    fn open_track_effects(&mut self, quick_last: bool) {
        self.open_track_effects_with_focus(quick_last, TrackEffectFocus::None);
    }

    fn open_track_effects_with_focus(&mut self, quick_last: bool, initial_focus: TrackEffectFocus) {
        let editor = self.current_editor();
        let ti = editor.cursor.track_idx;
        let sp = editor.cursor.space_idx;

        let mut tempo_val = editor.song.initial_tempo.clamp(30, 500);
        let (
            mut prog_val,
            mut let_ring,
            mut use_bank,
            mut bank_val,
            mut vol_val,
            mut pb_val,
            mut mod_val,
            mut pan_val,
            mut reverb_val,
            mut chorus_val,
        ) = if let Some(tr) = editor.song.tracks.get(ti) {
            (
                tr.clean_program,
                !tr.dont_let_ring,
                false,
                tr.midi_bank,
                tr.volume,
                tr.pitch_bend,
                tr.modulation,
                tr.pan,
                tr.reverb,
                tr.chorus,
            )
        } else {
            (27, true, false, 0, 96, 0, 0, 64, 0, 0)
        };

        let mut en_tempo = false;
        let mut en_instr = false;
        let mut en_volume = false;
        let mut stroke_down = false;
        let mut stroke_up = false;
        let mut en_pitch_bend = false;
        let mut en_modulation = false;
        let mut en_pan = false;
        let mut en_reverb = false;
        let mut en_chorus = false;

        if let Some(tr) = editor.song.tracks.get(ti) {
            for (&eff_sp, list) in tr.track_effects.range(..=sp) {
                for fx in list {
                    match fx.id {
                        track_fx::TEMPO => {
                            tempo_val = fx.value.clamp(30, 500);
                            if eff_sp == sp {
                                en_tempo = true;
                            }
                        }
                        track_fx::INSTRUMENT => {
                            use_bank = (fx.value & 0x8000) != 0;
                            bank_val = ((fx.value >> 8) & 0x7F) as u8;
                            let_ring = (fx.value & 0x80) == 0;
                            prog_val = (fx.value & 0x7F) as u8;
                            if eff_sp == sp {
                                en_instr = true;
                            }
                        }
                        track_fx::VOLUME => {
                            vol_val = (fx.value as u8).min(127);
                            if eff_sp == sp {
                                en_volume = true;
                            }
                        }
                        track_fx::STROKE_DOWN if eff_sp == sp => {
                            stroke_down = true;
                            stroke_up = false;
                        }
                        track_fx::STROKE_UP if eff_sp == sp => {
                            stroke_up = true;
                            stroke_down = false;
                        }
                        track_fx::PITCH_BEND => {
                            pb_val = (fx.value as i16).clamp(-2400, 2400);
                            if eff_sp == sp {
                                en_pitch_bend = true;
                            }
                        }
                        track_fx::MODULATION => {
                            mod_val = (fx.value as u8).min(127);
                            if eff_sp == sp {
                                en_modulation = true;
                            }
                        }
                        track_fx::PAN => {
                            pan_val = (fx.value as u8).min(127);
                            if eff_sp == sp {
                                en_pan = true;
                            }
                        }
                        track_fx::REVERB => {
                            reverb_val = (fx.value as u8).min(127);
                            if eff_sp == sp {
                                en_reverb = true;
                            }
                        }
                        track_fx::CHORUS => {
                            chorus_val = (fx.value as u8).min(127);
                            if eff_sp == sp {
                                en_chorus = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut en_ext_cc7 = false;
        let mut ext_cc7_val = 127u8;
        let mut en_ext_cc11 = false;
        let mut ext_cc11_val = 127u8;
        let mut en_ext_delay = false;
        let mut ext_delay_val = crate::delay::DelayFx::default();
        let mut en_ext_title = false;
        let mut ext_title_val = String::new();
        let mut en_ext_color = false;
        let mut ext_color_val = String::new();

        if let Some(tr) = editor.song.tracks.get(ti) {
            let plain = tr.track_space_to_plain(sp);
            ext_cc7_val = tr
                .ext_cc7
                .range(..=sp)
                .next_back()
                .map(|(_, &v)| v.min(127))
                .or(tr.initial_cc7.map(|v| v.min(127)))
                .unwrap_or(127);
            en_ext_cc7 = tr.ext_cc7.contains_key(&sp);
            ext_cc11_val = tr
                .ext_cc11
                .range(..=sp)
                .next_back()
                .map(|(_, &v)| v.min(127))
                .or(tr.initial_cc11.map(|v| v.min(127)))
                .unwrap_or(127);
            en_ext_cc11 = tr.ext_cc11.contains_key(&sp);
            if let Some((_, d)) = tr.ext_delay.range(..=sp).next_back() {
                ext_delay_val = *d;
            }
            en_ext_delay = tr.ext_delay.contains_key(&sp);
            if let Some(t) = tr.ext_titles.get(&plain) {
                en_ext_title = true;
                ext_title_val = t.clone();
            } else if let Some(t) = tr.ext_title.as_deref() {
                ext_title_val = t.to_string();
            }
            if let Some(c) = tr.ext_colors.get(&plain) {
                en_ext_color = true;
                ext_color_val = c.clone();
            } else if let Some(c) = tr.ext_color.as_deref() {
                ext_color_val = c.to_string();
            }
        }

        if quick_last
            && !(en_tempo
                || en_instr
                || en_volume
                || stroke_down
                || stroke_up
                || en_pitch_bend
                || en_modulation
                || en_pan
                || en_reverb
                || en_chorus
                || en_ext_cc7
                || en_ext_cc11
                || en_ext_delay
                || en_ext_title
                || en_ext_color)
        {
            match editor.last_track_fx_id.unwrap_or(track_fx::VOLUME) {
                track_fx::TEMPO => en_tempo = true,
                track_fx::INSTRUMENT => en_instr = true,
                track_fx::VOLUME => en_volume = true,
                track_fx::STROKE_DOWN => stroke_down = true,
                track_fx::STROKE_UP => stroke_up = true,
                track_fx::PITCH_BEND => en_pitch_bend = true,
                track_fx::MODULATION => en_modulation = true,
                track_fx::PAN => en_pan = true,
                track_fx::REVERB => en_reverb = true,
                track_fx::CHORUS => en_chorus = true,
                track_fx::EXT_CC7 => en_ext_cc7 = true,
                track_fx::EXT_CC11 => en_ext_cc11 = true,
                track_fx::EXT_DELAY => en_ext_delay = true,
                track_fx::EXT_TITLE => en_ext_title = true,
                track_fx::EXT_COLOR => en_ext_color = true,
                _ => en_volume = true,
            }
        }

        self.dialog = ActiveDialog::TrackEffects {
            initial_focus,
            track_idx: ti,
            space_idx: sp,
            en_tempo,
            tempo_val,
            tap_open: false,
            last_tap: None,
            tap_intervals: Vec::new(),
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
        };
    }

    fn open_fade_slide_dialog(&mut self) {
        let sel_len = self
            .current_editor()
            .selection
            .map_or(0, |s| s.end_space.saturating_sub(s.start_space) + 1);
        if sel_len < 3 {
            self.dialog = ActiveDialog::Error(
                "Select at least 3 spaces on a track before applying a Fade/Slide Effect."
                    .to_string(),
            );
            return;
        }
        self.dialog = ActiveDialog::FadeSlide {
            fade_volume: false,
            fade_pan: false,
            fade_modulation: false,
            fade_reverb: false,
            fade_chorus: false,
            fade_pitch_bend: false,
            fade_ext_cc7: false,
            fade_ext_cc11: false,
            from_val: 0,
            to_val: 127,
            increase_res: false,
            res_mult: 4,
            shape: FadeShape::Linear,
        };
    }

    fn start_play(&mut self, current_track_only: bool) {
        let doc = self.current_doc();
        let start_plain = doc
            .editor
            .current_track()
            .map_or(0, |t| t.track_space_to_plain(doc.editor.cursor.space_idx));
        self.start_play_at(current_track_only, start_plain, false);
    }

    fn start_play_at(
        &mut self,
        current_track_only: bool,
        start_plain: usize,
        preserve_start_pos: bool,
    ) {
        let doc = self.current_doc();
        let doc_id = doc.id;
        let start_pos = if preserve_start_pos {
            self.playback_start_pos
                .unwrap_or((doc.editor.cursor.track_idx, doc.editor.cursor.space_idx))
        } else {
            (doc.editor.cursor.track_idx, doc.editor.cursor.space_idx)
        };
        let only = if current_track_only {
            Some(doc.editor.cursor.track_idx)
        } else {
            None
        };
        let ignore_rep = doc.editor.ignore_repeats_on_playback;
        let res = self.midi.start_playback(
            &self.tabs[self.active_tab].editor.song,
            start_plain,
            only,
            ignore_rep,
            &self.options,
        );
        match res {
            Ok(()) => {
                self.playback_tab_id = Some(doc_id);
                self.playback_mode_all = Some(!current_track_only);
                self.playback_start_pos = Some(start_pos);
                self.was_playing = true;
                self.tabs[self.active_tab].scroll.last_followed_playhead = None;
            }
            Err(e) => {
                self.playback_tab_id = None;
                self.playback_mode_all = None;
                self.playback_start_pos = None;
                self.was_playing = false;
                #[cfg(not(target_os = "macos"))]
                {
                    if self.options.preferred_midi_port == RSYNTH_PIPE_PORT_NAME {
                        self.dialog = ActiveDialog::RsynthNotDetected {
                            current_track_only,
                            start_plain,
                            preserve_start_pos,
                        };
                    } else {
                        self.current_editor_mut().status_notice = Some(e);
                    }
                }
                #[cfg(target_os = "macos")]
                {
                    let preferred = self.options.preferred_midi_port.clone();
                    if !preferred.is_empty() && preferred != BUILTIN_SYNTH_PORT_NAME {
                        self.dialog = ActiveDialog::MidiOutputUnavailable {
                            port_name: preferred,
                            current_track_only,
                            start_plain,
                            preserve_start_pos,
                        };
                    } else {
                        self.current_editor_mut().status_notice = Some(e);
                    }
                }
            }
        }
    }

    fn stop_playback_now(&mut self, apply_rewind: bool) {
        let snap = self.midi.snapshot();
        self.midi.stop();
        self.was_playing = false;
        self.playback_mode_all = None;
        let target_idx = self
            .playback_tab_id
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
            .unwrap_or(self.active_tab);
        self.playback_tab_id = None;
        if apply_rewind {
            let rewind = self.options.rewind_on_stop;
            let doc = &mut self.tabs[target_idx];
            if rewind {
                if let Some((start_ti, start_sp)) = self.playback_start_pos.take() {
                    let ti = start_ti.min(doc.editor.song.tracks.len().saturating_sub(1));
                    doc.editor
                        .set_cursor(ti, start_sp, doc.editor.cursor.visual_string);
                    doc.scroll.scroll_to_cursor = true;
                }
            } else if snap.is_playing {
                if let Some(tr) = doc.editor.current_track() {
                    let stopped_sp = tr.plain_to_track_space(snap.current_plain_space);
                    doc.editor.set_cursor(
                        doc.editor.cursor.track_idx,
                        stopped_sp,
                        doc.editor.cursor.visual_string,
                    );
                    doc.scroll.scroll_to_cursor = true;
                }
            }
        }
        self.playback_start_pos = None;
    }

    fn toggle_metronome(&mut self) {
        self.options.metronome_enabled = !self.options.metronome_enabled;
        self.options.save();
        self.midi.update_metronome(&self.options);
    }

    fn set_zoom_pct(&mut self, pct: i32) {
        let snapped = (((pct + 2) / 5) * 5).clamp(60, 220);
        self.options.zoom = snapped as f32 / 100.0;
    }

    fn step_zoom(&mut self, steps_5pct: i32) {
        let cur_pct = (self.options.zoom * 100.0).round() as i32;
        let cur_snapped = (((cur_pct + 2) / 5) * 5).clamp(60, 220);
        let next_pct = (cur_snapped + steps_5pct * 5).clamp(60, 220);
        self.options.zoom = next_pct as f32 / 100.0;
    }

    fn try_shift_notes(&mut self, all_tracks: bool, dir: isize) {
        if let Err(msg) = self.current_editor_mut().shift_notes(all_tracks, dir) {
            self.dialog = ActiveDialog::Error(msg);
        }
    }

    fn open_merge_tracks_dialog(&mut self) {
        let count = self.current_editor().song.tracks.len();
        self.dialog = ActiveDialog::MergeTracks(dialogs::MergeTracksState {
            source_checked: vec![false; count],
            merge_fx: false,
            source_action: crate::midi2tab::MergeSourceAction::RemoveIfSuccessful,
            dest_mode: crate::midi2tab::MergeDestMode::Auto,
            custom_track: None,
            editing_custom: None,
        });
    }

    fn try_shift_notes_and_bars(&mut self, dir: isize) {
        if let Err(msg) = self.current_editor_mut().shift_notes_and_bars(dir) {
            self.dialog = ActiveDialog::Error(msg);
        }
    }

    /// macOS: Command-key shortcuts. Rabit's TabIt-style ones live on Control instead.
    /// The menu bar handles most of these first; the rest arrive here.
    #[cfg(target_os = "macos")]
    fn handle_command_shortcuts(&mut self, ctx: &Context, events: &[Event], shift: bool, alt: bool) {
        // The menu shortcut is the main Return key, so this is the number pad's Enter.
        if return_pressed(events) {
            self.start_play(shift);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
            self.step_zoom(1);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Minus)) {
            self.step_zoom(-1);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Num0)) {
            self.set_zoom_pct(100);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::N)) {
            self.dialog = ActiveDialog::NewSong {
                spaces_per_bar: 16,
                num_bars: 8,
                tempo: 120,
            };
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::O)) {
            self.open_tbt_dialog();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::S)) {
            self.save_tbt(shift);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::W)) {
            if self.tabs.len() > 1 {
                self.request_close_tab(self.active_tab);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Tab)) && self.tabs.len() > 1 {
            if shift {
                self.active_tab = if self.active_tab == 0 {
                    self.tabs.len() - 1
                } else {
                    self.active_tab - 1
                };
            } else {
                self.active_tab = (self.active_tab + 1) % self.tabs.len();
            }
            self.ensure_active_tab_visible = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Z)) {
            // Shift+Cmd+Z is Redo.
            if shift {
                self.current_editor_mut().redo();
                return;
            }
            self.current_editor_mut().undo();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Y)) {
            self.current_editor_mut().redo();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::D)) {
            if shift {
                self.current_editor_mut().paste_bar_into_next();
            } else {
                self.current_editor_mut().duplicate_current_bar();
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::B)) {
            self.current_editor_mut().toggle_staff_break();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::A)) {
            let ti = self.current_editor().cursor.track_idx;
            self.open_track_properties(ti);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::G)) {
            self.dialog = ActiveDialog::GoToBar { bar: 1 };
            return;
        }
        let pressed_hash = ctx.input(|i| {
            (i.key_pressed(Key::Num3) && shift)
                || (i.key_pressed(Key::Quote) && !shift)
                || (i.key_pressed(Key::Backslash) && !shift)
        }) || events.iter().any(|ev| matches!(ev, Event::Text(t) if t == "#"));
        if pressed_hash {
            self.dialog = ActiveDialog::TimeAtCursor;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Backspace)) {
            self.current_editor_mut()
                .clear_track_effects_at_cursor_or_selection();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Delete)) {
            self.try_shift_notes(true, -1);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Insert)) {
            self.try_shift_notes(true, 1);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            if alt {
                self.current_editor_mut().adjust_notes_semitones(12);
            } else {
                self.current_editor_mut().move_note_vertical(-1);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
            if alt {
                self.current_editor_mut().adjust_notes_semitones(-12);
            } else {
                self.current_editor_mut().move_note_vertical(1);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
            if alt {
                self.try_shift_notes_and_bars(-1);
            } else {
                self.try_shift_notes(shift, -1);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
            if alt {
                self.try_shift_notes_and_bars(1);
            } else {
                self.try_shift_notes(shift, 1);
            }
            return;
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context) {
        // egui-winit 0.31 swallows Ctrl+V (when clipboard is empty/non-text) and maps
        // Windows CUA aliases (Ctrl+Insert, Shift+Insert, Ctrl+Shift+Insert, Shift+Delete,
        // Ctrl+Shift+Delete) to Event::Copy / Event::Paste / Event::Cut without emitting
        // Key::Insert or Key::Delete. Poll physical key states on Windows so clipboard and
        // structural shift shortcuts never collide.
        #[cfg(target_os = "windows")]
        let (
            win_v_edge,
            win_v_down,
            win_c_down,
            win_x_down,
            win_ins_down,
            win_ins_edge,
            win_del_down,
            win_del_edge,
        ) = {
            #[link(name = "user32")]
            extern "system" {
                fn GetAsyncKeyState(v_key: i32) -> i16;
            }
            const VK_C: i32 = 0x43;
            const VK_V: i32 = 0x56;
            const VK_X: i32 = 0x58;
            const VK_INSERT: i32 = 0x2D;
            const VK_DELETE: i32 = 0x2E;
            let c_down = unsafe { (GetAsyncKeyState(VK_C) as u16 & 0x8000) != 0 };
            let v_down = unsafe { (GetAsyncKeyState(VK_V) as u16 & 0x8000) != 0 };
            let x_down = unsafe { (GetAsyncKeyState(VK_X) as u16 & 0x8000) != 0 };
            let ins_down = unsafe { (GetAsyncKeyState(VK_INSERT) as u16 & 0x8000) != 0 };
            let del_down = unsafe { (GetAsyncKeyState(VK_DELETE) as u16 & 0x8000) != 0 };
            let v_edge = v_down && !self.win_v_was_down;
            let ins_edge = ins_down && !self.win_ins_was_down;
            let del_edge = del_down && !self.win_del_was_down;
            self.win_v_was_down = v_down;
            self.win_ins_was_down = ins_down;
            self.win_del_was_down = del_down;
            (
                v_edge, v_down, c_down, x_down, ins_down, ins_edge, del_down, del_edge,
            )
        };
        #[cfg(not(target_os = "windows"))]
        let (
            win_v_edge,
            win_v_down,
            win_c_down,
            win_x_down,
            win_ins_down,
            win_ins_edge,
            win_del_down,
            win_del_edge,
        ) = (false, false, false, false, false, false, false, false);

        let pending_tab_cycle = std::mem::take(&mut self.pending_tab_cycle);

        let dialog_open = !matches!(self.dialog, ActiveDialog::None);
        if dialog_open {
            if matches!(self.dialog, ActiveDialog::Error(_))
                && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape))
            {
                self.dialog = ActiveDialog::None;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.dialog = ActiveDialog::None;
            }
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }

        if pending_tab_cycle != 0 && self.tabs.len() > 1 {
            if pending_tab_cycle < 0 {
                self.active_tab = if self.active_tab == 0 {
                    self.tabs.len() - 1
                } else {
                    self.active_tab - 1
                };
            } else {
                self.active_tab = (self.active_tab + 1) % self.tabs.len();
            }
            self.ensure_active_tab_visible = true;
            ctx.memory_mut(|mem| {
                if let Some(fid) = mem.focused() {
                    mem.surrender_focus(fid);
                }
            });
            return;
        }

        let events = ctx.input(|i| i.events.clone());
        let mods = ctx.input(|i| i.modifiers);
        let ctrl = mods.ctrl || mods.command;
        let shift = mods.shift;
        let alt = mods.alt;
        let focused = ctx.input(|i| i.focused);
        let key_del = ctx.input(|i| i.key_pressed(Key::Delete));
        let key_ins = ctx.input(|i| i.key_pressed(Key::Insert));
        let has_c = ctx.input(|i| i.key_pressed(Key::C));
        let has_x = ctx.input(|i| i.key_pressed(Key::X));
        let has_v = ctx.input(|i| i.key_pressed(Key::V));
        let ins_del_active = key_del
            || key_ins
            || (focused && (win_ins_down || win_del_down || win_ins_edge || win_del_edge));

        let mut want_cut = false;
        let mut want_copy = false;
        let mut want_paste = false;
        let mut saw_cua_copy_or_paste = false;
        let mut saw_cua_cut = false;
        let mut wheel_zoom_steps = 0_i32;
        for ev in &events {
            match ev {
                Event::Cut => {
                    saw_cua_cut = true;
                    if !ins_del_active && (!cfg!(target_os = "windows") || win_x_down || has_x) {
                        want_cut = true;
                    }
                }
                Event::Copy => {
                    saw_cua_copy_or_paste = true;
                    if !ins_del_active && (!cfg!(target_os = "windows") || win_c_down || has_c) {
                        want_copy = true;
                    }
                }
                Event::Paste(_) => {
                    saw_cua_copy_or_paste = true;
                    if !ins_del_active
                        && (!cfg!(target_os = "windows") || win_v_down || win_v_edge || has_v)
                    {
                        want_paste = true;
                    }
                }
                Event::MouseWheel {
                    delta, modifiers, ..
                } if modifiers.ctrl || modifiers.command => {
                    if delta.y > 0.0 {
                        wheel_zoom_steps += 1;
                    } else if delta.y < 0.0 {
                        wheel_zoom_steps -= 1;
                    }
                }
                Event::Zoom(factor) => {
                    if *factor > 1.02 {
                        wheel_zoom_steps += 1;
                    } else if *factor < 0.98 {
                        wheel_zoom_steps -= 1;
                    }
                }
                _ => {}
            }
        }
        if wheel_zoom_steps != 0 {
            self.step_zoom(wheel_zoom_steps);
        }

        let del_triggered = key_del
            || (focused
                && (win_del_edge || (win_del_down && saw_cua_cut && !win_x_down && !has_x)));
        let ins_triggered = key_ins
            || (focused
                && (win_ins_edge
                    || (win_ins_down
                        && saw_cua_copy_or_paste
                        && !win_c_down
                        && !win_v_down
                        && !has_c
                        && !has_v)));

        if want_cut || (ctrl && has_x) {
            self.current_editor_mut().copy(true);
            return;
        }
        if want_copy || (ctrl && has_c) {
            self.current_editor_mut().copy(false);
            return;
        }
        let hw_paste = win_v_edge && ctrl && !alt && focused;
        let now = Instant::now();
        let paste_suppressed = self
            .paste_event_suppress_until
            .is_some_and(|until| now < until);
        if hw_paste {
            self.paste_event_suppress_until = Some(now + Duration::from_millis(80));
            self.trigger_paste();
            return;
        }
        if !paste_suppressed && (want_paste || (ctrl && has_v)) {
            self.trigger_paste();
            return;
        }

        if ctx.input(|i| i.key_pressed(Key::F5)) {
            self.start_play(true);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F6)) {
            self.start_play(false);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F8)) {
            self.stop_playback_now(true);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F9)) {
            self.options.rewind_on_stop = !self.options.rewind_on_stop;
            self.options.save();
            let msg = if self.options.rewind_on_stop {
                "Rewind After Stop: On"
            } else {
                "Rewind After Stop: Off"
            };
            self.current_editor_mut().status_notice = Some(msg.to_string());
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            self.toggle_metronome();
            let msg = if self.options.metronome_enabled {
                "Metronome: On"
            } else {
                "Metronome: Off"
            };
            self.current_editor_mut().status_notice = Some(msg.to_string());
            return;
        }

        #[cfg(target_os = "macos")]
        if mods.command {
            self.handle_command_shortcuts(ctx, &events, shift, alt);
            return;
        }

        if ctrl {
            if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
                self.step_zoom(1);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Minus)) {
                self.step_zoom(-1);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Num0)) {
                self.set_zoom_pct(100);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Comma)) {
                self.dialog = ActiveDialog::Options {
                    tab: OptionsTab::General,
                    draft: self.options.clone(),
                    new_theme_name: String::new(),
                };
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::N)) {
                self.dialog = ActiveDialog::NewSong {
                    spaces_per_bar: 16,
                    num_bars: 8,
                    tempo: 120,
                };
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::O)) {
                self.open_tbt_dialog();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::S)) {
                self.save_tbt(shift);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::W)) {
                self.open_atr_dialog();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Z)) {
                if shift {
                    self.current_editor_mut().redo();
                } else {
                self.current_editor_mut().undo();
                }
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Y)) {
                self.current_editor_mut().redo();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Q)) {
                self.open_track_effects_with_focus(false, TrackEffectFocus::Controller);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::K)) {
                self.current_editor_mut().toggle_staff_break();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::E)) {
                self.current_editor_mut().toggle_open_repeat();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::R)) {
                self.handle_repeat_close_action();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::L)) {
                self.open_title_comments_dialog();
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::M)) {
                let bpm = self.current_editor().song.initial_tempo.clamp(30, 500);
                self.dialog = ActiveDialog::Tempo {
                    bpm,
                    apply_initial: true,
                    last_tap: None,
                    tap_intervals: Vec::new(),
                };
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::T)) {
                self.open_track_effects_with_focus(false, TrackEffectFocus::Tempo);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::I)) {
                self.open_track_effects_with_focus(false, TrackEffectFocus::Instrument);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::H)) {
                self.open_track_effects_with_focus(false, TrackEffectFocus::Volume);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::D)) {
                self.current_editor_mut().toggle_track_stroke(true);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::U)) {
                self.current_editor_mut().toggle_track_stroke(false);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::A)) {
                let ti = self.current_editor().cursor.track_idx;
                self.open_track_properties(ti);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::G)) {
                self.dialog = ActiveDialog::GoToBar { bar: 1 };
                return;
            }
            let pressed_hash = ctx.input(|i| {
                (i.key_pressed(Key::Num3) && shift)
                    || (i.key_pressed(Key::Quote) && !shift)
                    || (i.key_pressed(Key::Backslash) && !shift)
            }) || events.iter().any(|ev| matches!(ev, Event::Text(t) if t == "#"));
            if pressed_hash {
                self.dialog = ActiveDialog::TimeAtCursor;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Backspace)) {
                self.current_editor_mut()
                    .clear_track_effects_at_cursor_or_selection();
                return;
            }
            if del_triggered {
                if shift {
                    self.try_shift_notes_and_bars(-1);
                } else {
                self.try_shift_notes(true, -1);
                }
                return;
            }
            if ins_triggered {
                if shift {
                    self.try_shift_notes_and_bars(1);
                } else {
                self.try_shift_notes(true, 1);
                }
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
                if alt {
                    self.current_editor_mut().adjust_notes_semitones(12);
                } else {
                    self.current_editor_mut().move_note_vertical(-1);
                }
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
                if alt {
                    self.current_editor_mut().adjust_notes_semitones(-12);
                } else {
                    self.current_editor_mut().move_note_vertical(1);
                }
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
                let doc = self.current_doc_mut();
                if alt {
                    doc.editor.move_cursor_staff_break(-1, shift);
                } else {
                    doc.editor.move_cursor_bar(-1, shift);
                }
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
                let doc = self.current_doc_mut();
                if alt {
                    doc.editor.move_cursor_staff_break(1, shift);
                } else {
                    doc.editor.move_cursor_bar(1, shift);
                }
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::PageUp)) {
                let doc = self.current_doc_mut();
                doc.editor.move_cursor_track(-1, shift);
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::PageDown)) {
                let doc = self.current_doc_mut();
                doc.editor.move_cursor_track(1, shift);
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Home)) {
                let doc = self.current_doc_mut();
                doc.editor.move_cursor_song_edge(false, shift);
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::End)) {
                let doc = self.current_doc_mut();
                doc.editor.move_cursor_song_edge(true, shift);
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            return;
        }

        // macOS: laptops have no Insert key, so Option-arrows also shift bar lines.
        #[cfg(target_os = "macos")]
        if alt {
            if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
                self.current_editor_mut().shift_bar_lines(-1);
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
                self.current_editor_mut().shift_bar_lines(1);
                return;
            }
        }

        if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
            let doc = self.current_doc_mut();
            doc.editor.move_cursor_spaces(-1, shift);
            doc.scroll.scroll_to_cursor = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
            let doc = self.current_doc_mut();
            doc.editor.move_cursor_spaces(1, shift);
            doc.scroll.scroll_to_cursor = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            if alt {
                self.current_editor_mut().adjust_notes_semitones(1);
            } else {
                self.current_editor_mut().move_cursor_string(-1);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
            if alt {
                self.current_editor_mut().adjust_notes_semitones(-1);
            } else {
                self.current_editor_mut().move_cursor_string(1);
            }
            return;
        }
        // macOS: Page Up/Down and Home/End move along the track, and Return
        // plays it, or stops whatever is playing.
        #[cfg(target_os = "macos")]
        {
            let page = ctx.input(|i| {
                i.key_pressed(Key::PageDown) as isize - i.key_pressed(Key::PageUp) as isize
            });
            if page != 0 {
                let doc = self.current_doc_mut();
                if alt {
                    doc.editor.move_cursor_staff_break(page, shift);
                } else if page > 0
                    && shift
                    && doc.editor.selection.is_some()
                    && !doc.editor.select_all_tracks
                {
                    doc.editor.select_all_tracks = true;
                    doc.editor.status_notice = Some("Selection Mode: All Tracks".to_string());
                    return;
                } else {
                    doc.editor.move_cursor_bar(page, shift);
                }
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            let end = ctx.input(|i| i.key_pressed(Key::End));
            if end || ctx.input(|i| i.key_pressed(Key::Home)) {
                let doc = self.current_doc_mut();
                let last = doc
                    .editor
                    .current_track()
                    .map_or(0, |t| t.spaces.len().saturating_sub(1));
                let (ti, vs) = (doc.editor.cursor.track_idx, doc.editor.cursor.visual_string);
                doc.editor.set_cursor(ti, if end { last } else { 0 }, vs);
                doc.scroll.scroll_to_cursor = true;
                return;
            }
            if return_pressed(&events) {
                if self.midi.is_playing() {
                    self.stop_playback_now(true);
                } else {
                    self.start_play(true);
                }
                return;
            }
        }
        if ctx.input(|i| i.key_pressed(Key::PageUp)) {
            let doc = self.current_doc_mut();
            doc.editor.move_cursor_track(-1, shift);
            doc.scroll.scroll_to_cursor = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::PageDown)) {
            let doc = self.current_doc_mut();
            doc.editor.move_cursor_track(1, shift);
            doc.scroll.scroll_to_cursor = true;
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Backspace)) {
            // This is the main Delete key on a Mac, so there it still clears notes.
            let ed = self.current_editor_mut();
            let on_string = ed.current_track().is_some_and(|t| {
                (0..t.string_count as isize).contains(&ed.cursor.visual_string)
            });
            if cfg!(target_os = "macos") && (on_string || ed.selection.is_some()) {
                ed.clear_at_cursor_or_selection(true);
            } else {
                ed.backspace_text_row();
            }
            return;
        }
        if del_triggered {
            if shift {
                self.current_editor_mut().shift_bar_lines(-1);
            } else {
                self.try_shift_notes(false, -1);
            }
            return;
        }
        if ins_triggered {
            if shift {
                self.current_editor_mut().shift_bar_lines(1);
            } else {
                self.try_shift_notes(false, 1);
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Space)) {
            let doc = self.current_doc_mut();
            let on_text_row = doc.editor.current_track().is_some_and(|t| {
                doc.editor.cursor.visual_string == -1
                    || doc.editor.cursor.visual_string == t.string_count as isize
            });
            if !on_text_row {
                doc.editor.clear_at_cursor_or_selection(false);
                return;
            }
        }

        for ev in events {
            if let Event::Text(text) = ev {
                for ch in text.chars() {
                    let on_text_row = self.current_editor().current_track().is_some_and(|t| {
                        self.current_editor().cursor.visual_string == -1
                            || self.current_editor().cursor.visual_string == t.string_count as isize
                    });
                    if on_text_row {
                        self.current_editor_mut().enter_text_char(ch);
                        continue;
                    }

                    if let Some(digit) = ch.to_digit(10) {
                        if self.current_editor_mut().enter_fret_digit(digit as u8) {
                            let doc = &self.tabs[self.active_tab];
                            self.midi.preview_space(
                                &doc.editor.song,
                                doc.editor.cursor.track_idx,
                                doc.editor.cursor.space_idx,
                                doc.editor.play_while_editing,
                                &self.options,
                            );
                        }
                    } else if ch == 'x' || ch == 'X' {
                        if self
                            .current_editor_mut()
                            .enter_muted_or_stopped(MUTED_STRING)
                        {
                            let doc = &self.tabs[self.active_tab];
                            self.midi.preview_space(
                                &doc.editor.song,
                                doc.editor.cursor.track_idx,
                                doc.editor.cursor.space_idx,
                                doc.editor.play_while_editing,
                                &self.options,
                            );
                        }
                    } else if ch == '*' {
                        self.current_editor_mut()
                            .enter_muted_or_stopped(STOPPED_STRING);
                    } else if ch == 'f' || ch == 'F' {
                        self.open_track_effects(shift);
                    } else if ch == '|' {
                        self.current_editor_mut().toggle_barline_at_cursor();
                    } else if ch == '[' {
                        self.current_editor_mut().toggle_open_repeat();
                    } else if ch == ']' {
                        self.handle_repeat_close_action();
                    } else if let Some(eff_code) = string_effect_from_char(ch) {
                        self.current_editor_mut().toggle_string_effect(eff_code);
                    }
                }
            }
        }
    }

    // macOS uses the native menu bar and mac_menu's strip instead.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn render_menus(&mut self, ui: &mut egui::Ui, ctx: &Context) {
        let mod_key = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };

        ui.menu_button("File", |ui| {
            if ui.button(format!("New Song... ({mod_key}+N)")).clicked() {
                self.dialog = ActiveDialog::NewSong {
                    spaces_per_bar: 16,
                    num_bars: 8,
                    tempo: 120,
                };
                ui.close_menu();
            }
            if ui.button(format!("Open .tbt... ({mod_key}+O)")).clicked() {
                self.open_tbt_dialog();
                ui.close_menu();
            }
            ui.menu_button("Import MIDI...", |ui| {
                if ui.button("As a new song...").clicked() {
                    self.import_midi_as_new_song();
                    ui.close_menu();
                }
                if ui.button("To current song...").clicked() {
                    self.import_midi_to_current_song();
                    ui.close_menu();
                }
            });
            if ui.button(format!("Save .tbt ({mod_key}+S)")).clicked() {
                self.save_tbt(false);
                ui.close_menu();
            }
            if ui.button(format!("Save As .tbt... ({mod_key}+Shift+S)")).clicked() {
                self.save_tbt(true);
                ui.close_menu();
            }
            if self.tabs.len() > 1 && ui.button("Save All...").clicked() {
                self.dialog = ActiveDialog::ConfirmSaveAll {
                    count: self.tabs.len(),
                };
                ui.close_menu();
            }
            ui.separator();
            if self.options.recent_files.is_empty() {
                ui.add_enabled(false, egui::Button::new("No Recent Files"));
            } else {
                let mut open_recent: Option<PathBuf> = None;
                let recents = self.options.recent_files.clone();
                for (idx, path_str) in recents.iter().enumerate() {
                    let p = Path::new(path_str);
                    let fname = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path_str.clone());
                    if ui
                        .button(format!("{}  {}", idx + 1, fname))
                        .on_hover_text(path_str)
                        .clicked()
                    {
                        open_recent = Some(PathBuf::from(path_str));
                        ui.close_menu();
                    }
                }
                if let Some(rp) = open_recent {
                    self.open_path(rp);
                }
            }
            ui.separator();
            ui.menu_button("Export...", |ui| {
                if ui.button("Standard MIDI (.mid)...").clicked() {
                    let default_file_name = default_midi_export_name(self.current_doc());
                    let song = &self.current_editor().song;
                    let ch_map = song.compute_midi_channel_map();
                    let track_names = song
                        .tracks
                        .iter()
                        .enumerate()
                        .map(|(i, tr)| {
                            if let Some(t) = tr
                                .ext_title
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                t.to_string()
                            } else {
                                let is_ch10 = ch_map.get(i).copied() == Some(9);
                                track_instrument_name(tr, is_ch10).to_string()
                            }
                        })
                        .collect();
                    self.dialog = ActiveDialog::ExportMidi {
                        all_tracks: true,
                        include_muted: true,
                        include_bank_selects: self.options.enable_bank_selection,
                        include_repeats: true,
                        default_file_name,
                        track_names,
                    };
                    ui.close_menu();
                }
                if ui.button("MusicXML (.musicxml)...").clicked() {
                    let default_file_name = default_musicxml_export_name(self.current_doc());
                    let song = &self.current_editor().song;
                    let ch_map = song.compute_midi_channel_map();
                    let track_modes = song
                        .tracks
                        .iter()
                        .enumerate()
                        .map(|(i, tr)| {
                            let is_ch10 = ch_map.get(i).copied() == Some(9);
                            suggest_track_mode(tr, is_ch10)
                        })
                        .collect();
                    let track_count = song.tracks.len();
                    self.dialog = ActiveDialog::ExportMusicXml {
                        selected_tracks: vec![true; track_count],
                        include_muted: true,
                        include_repeats: true,
                        default_file_name,
                        track_modes,
                        track_clefs: vec![MusicXmlClef::Auto; track_count],
                        track_octave_shifts: vec![0; track_count],
                    };
                    ui.close_menu();
                }
                if ui.button("ASCII Text (.txt)...").clicked() {
                    let indices: Vec<usize> = (0..self.current_editor().song.tracks.len()).collect();
                    let preview = export_ascii_text(&self.current_editor().song, 80, true, &indices);
                    self.dialog = ActiveDialog::ExportText {
                        all_tracks: true,
                        line_width: 80,
                        break_at_bar: true,
                        preview,
                    };
                    ui.close_menu();
                }
            });
            ui.separator();
            if ui.button(format!("Options... ({mod_key}+,)")).clicked() {
                self.dialog = ActiveDialog::Options {
                    tab: OptionsTab::General,
                    draft: self.options.clone(),
                    new_theme_name: String::new(),
                };
                ui.close_menu();
            }
            ui.separator();
            let quit_label = if cfg!(target_os = "macos") {
                "Quit (Cmd+Q)"
            } else {
                "Quit"
            };
            if ui.button(quit_label).clicked() {
                self.request_exit(ctx);
                ui.close_menu();
            }
        });

        ui.menu_button("Edit", |ui| {
            let can_undo = !self.current_editor().undo_stack.is_empty();
            if ui
                .add_enabled(can_undo, egui::Button::new(format!("Undo ({mod_key}+Z)")))
                .clicked()
            {
                self.current_editor_mut().undo();
                ui.close_menu();
            }
            let can_redo = !self.current_editor().redo_stack.is_empty();
            let redo_lbl = if cfg!(target_os = "macos") {
                "Redo (Cmd+Shift+Z)"
            } else {
                "Redo (Ctrl+Y / Ctrl+Shift+Z)"
            };
            if ui
                .add_enabled(can_redo, egui::Button::new(redo_lbl))
                .clicked()
            {
                self.current_editor_mut().redo();
                ui.close_menu();
            }
            ui.separator();
            let can_sel_all = self.current_editor().selection.is_some()
                && !self.current_editor().select_all_tracks;
            if ui
                .add_enabled(
                    can_sel_all,
                    egui::Button::new("Select All Tracks (Shift+PgUp/PgDn)"),
                )
                .clicked()
            {
                let ed = self.current_editor_mut();
                ed.select_all_tracks = true;
                ed.status_notice = Some("Selection Mode: All Tracks".to_string());
                ui.close_menu();
            }
            let can_copy = self.current_editor().has_copyable_content();
            if ui
                .add_enabled(can_copy, egui::Button::new(format!("Cut ({mod_key}+X)")))
                .clicked()
            {
                self.current_editor_mut().copy(true);
                ui.close_menu();
            }
            if ui
                .add_enabled(can_copy, egui::Button::new(format!("Copy ({mod_key}+C)")))
                .clicked()
            {
                self.current_editor_mut().copy(false);
                ui.close_menu();
            }
            let can_paste = self.current_editor().has_valid_clipboard();
            if ui
                .add_enabled(can_paste, egui::Button::new(format!("Paste ({mod_key}+V)")))
                .clicked()
            {
                self.trigger_paste();
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Clear (Space)").clicked() {
                self.current_editor_mut().clear_at_cursor_or_selection(false);
                ui.close_menu();
            }
            if ui
                .button(format!("Clear Track Effects ({mod_key}+BkSp)"))
                .clicked()
            {
                self.current_editor_mut()
                    .clear_track_effects_at_cursor_or_selection();
                ui.close_menu();
            }
            let sel_len = self
                .current_editor()
                .selection
                .map_or(0, |s| s.end_space.saturating_sub(s.start_space) + 1);
            if ui
                .add_enabled(sel_len >= 3, egui::Button::new("Fade/Slide Effect..."))
                .on_disabled_hover_text("Select at least 3 spaces on a track")
                .clicked()
            {
                self.open_fade_slide_dialog();
                ui.close_menu();
            }
            ui.separator();
            ui.menu_button("Shift", |ui| {
                if ui.button("Shift Notes Left (Del)").clicked() {
                    self.try_shift_notes(false, -1);
                    ui.close_menu();
                }
                if ui.button("Shift Notes Right (Ins)").clicked() {
                    self.try_shift_notes(false, 1);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(format!("Shift Notes Left on All Tracks ({mod_key}+Del)"))
                    .clicked()
                {
                    self.try_shift_notes(true, -1);
                    ui.close_menu();
                }
                if ui
                    .button(format!("Shift Notes Right on All Tracks ({mod_key}+Ins)"))
                    .clicked()
                {
                    self.try_shift_notes(true, 1);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Shift Bar Lines Left (Shift+Del)").clicked() {
                    self.current_editor_mut().shift_bar_lines(-1);
                    ui.close_menu();
                }
                if ui.button("Shift Bar Lines Right (Shift+Ins)").clicked() {
                    self.current_editor_mut().shift_bar_lines(1);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(format!("Shift Notes & Bar Lines Left ({mod_key}+Shift+Del)"))
                    .clicked()
                {
                    self.try_shift_notes_and_bars(-1);
                    ui.close_menu();
                }
                if ui
                    .button(format!("Shift Notes & Bar Lines Right ({mod_key}+Shift+Ins)"))
                    .clicked()
                {
                    self.try_shift_notes_and_bars(1);
                    ui.close_menu();
                }
            });
            ui.menu_button("Modify Notes", |ui| {
                if ui.button(format!("Move Note Up ({mod_key}+Up)")).clicked() {
                    self.current_editor_mut().move_note_vertical(-1);
                    ui.close_menu();
                }
                if ui.button(format!("Move Note Down ({mod_key}+Down)")).clicked() {
                    self.current_editor_mut().move_note_vertical(1);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Increment Note (Alt+Up)").clicked() {
                    self.current_editor_mut().adjust_notes_semitones(1);
                    ui.close_menu();
                }
                if ui.button("Decrement Note (Alt+Down)").clicked() {
                    self.current_editor_mut().adjust_notes_semitones(-1);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("Transpose Note Up ({mod_key}+Alt+Up)")).clicked() {
                    self.current_editor_mut().adjust_notes_semitones(12);
                    ui.close_menu();
                }
                if ui.button(format!("Transpose Note Down ({mod_key}+Alt+Down)")).clicked() {
                    self.current_editor_mut().adjust_notes_semitones(-12);
                    ui.close_menu();
                }
            });
            ui.separator();
            if ui.button("Insert Chord / Scale Helper...").clicked() {
                let start_vs = self.current_editor().cursor.visual_string.max(0) as usize;
                self.dialog = ActiveDialog::ChordScaleHelper {
                    tab: HelperTab::Chord,
                    root_fret: 0,
                    chord_idx: 0,
                    scale_idx: 2,
                    start_visual_str: start_vs,
                    step_spaces: 2,
                };
                ui.close_menu();
            }
            if ui.button("Skills...").clicked() {
                let has_sel = self.current_editor().selection.is_some();
                self.dialog = ActiveDialog::Skills(SkillsDialogState::open(has_sel));
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("Go to Bar... ({mod_key}+G)")).clicked() {
                self.dialog = ActiveDialog::GoToBar { bar: 1 };
                ui.close_menu();
            }
        });

        ui.menu_button("Song", |ui| {
            if ui.button(format!("Title & Comments... ({mod_key}+L)")).clicked() {
                self.open_title_comments_dialog();
                ui.close_menu();
            }
            if ui.button(format!("Tempo & Tap Tempo... ({mod_key}+M)")).clicked() {
                self.dialog = ActiveDialog::Tempo {
                    bpm: self.current_editor().song.initial_tempo.clamp(30, 500),
                    apply_initial: true,
                    last_tap: None,
                    tap_intervals: Vec::new(),
                };
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Add Bars...").clicked() {
                self.dialog = ActiveDialog::AddBars {
                    num_bars: 4,
                    spaces_per_bar: 16,
                    at_end: true,
                };
                ui.close_menu();
            }
            if ui.button("Recreate Bar Lines...").clicked() {
                self.dialog = ActiveDialog::RecreateBarLines { spaces_per_bar: 16 };
                ui.close_menu();
            }
            if ui.button("Remove Unused Bars...").clicked() {
                let (bar_count, _) = self.current_editor().count_unused_bars_after_cursor();
                self.dialog = ActiveDialog::ConfirmRemoveUnusedBars { bar_count };
                ui.close_menu();
            }
            let can_rm_atr = self.current_editor().can_remove_atr();
            if ui
                .add_enabled(can_rm_atr, egui::Button::new("Remove Alternate-Time Region"))
                .on_disabled_hover_text("Place cursor inside or select an Alternate-Time Region")
                .clicked()
            {
                if let Err(msg) = self.current_editor_mut().remove_atr() {
                    self.dialog = ActiveDialog::Error(msg);
                }
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("Time at Cursor... ({mod_key}+#)")).clicked() {
                self.dialog = ActiveDialog::TimeAtCursor;
                ui.close_menu();
            }
        });

        ui.menu_button("Create", |ui| {
            if ui.button("Bar Line (|)").clicked() {
                self.current_editor_mut().toggle_barline_at_cursor();
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("Staff Break ({mod_key}+K)")).clicked() {
                self.current_editor_mut().toggle_staff_break();
                ui.close_menu();
            }
            let open_rep_state = self.current_editor().cursor_open_repeat_bar();
            let mut open_rep_checked = open_rep_state.is_some_and(|(_, active)| active);
            let open_rep_resp = ui
                .add_enabled(
                    open_rep_state.is_some(),
                    egui::Checkbox::new(&mut open_rep_checked, format!("Repeat Open ({mod_key}+E)")),
                );
            if open_rep_resp.clicked() {
                self.current_editor_mut().toggle_open_repeat();
                ui.close_menu();
            }
            let close_rep_state = self.current_editor().cursor_close_repeat_bar();
            let mut close_rep_checked = close_rep_state.is_some_and(|(_, active, _)| active);
            let close_rep_resp = ui.add_enabled(
                close_rep_state.is_some(),
                egui::Checkbox::new(
                    &mut close_rep_checked,
                    format!("Repeat Close... ({mod_key}+R)"),
                ),
            );
            if close_rep_resp.clicked() {
                self.handle_repeat_close_action();
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Muted String (X)").clicked() {
                if self
                    .current_editor_mut()
                    .enter_muted_or_stopped(MUTED_STRING)
                {
                    let doc = &self.tabs[self.active_tab];
                    self.midi.preview_space(
                        &doc.editor.song,
                        doc.editor.cursor.track_idx,
                        doc.editor.cursor.space_idx,
                        doc.editor.play_while_editing,
                        &self.options,
                    );
                }
                ui.close_menu();
            }
            if ui.button("Stop String (*)").clicked() {
                self.current_editor_mut()
                    .enter_muted_or_stopped(STOPPED_STRING);
                ui.close_menu();
            }
            ui.menu_button("Effect", |ui| {
                for eff in STRING_EFFECTS {
                    let key_disp = if eff.symbol.is_ascii_alphabetic() {
                        eff.symbol.to_ascii_uppercase()
                    } else {
                        eff.symbol
                    };
                    if ui.button(format!("{} ({key_disp})", eff.label)).clicked() {
                        self.current_editor_mut().toggle_string_effect(eff.code);
                        ui.close_menu();
                    }
                }
            });
            ui.separator();
            if ui.button("Track Effects... (F)").clicked() {
                self.open_track_effects(false);
                ui.close_menu();
            }
            ui.menu_button("Specific Track Effect", |ui| {
                if ui.button(format!("Tempo Change... ({mod_key}+T)")).clicked() {
                    self.open_track_effects_with_focus(false, TrackEffectFocus::Tempo);
                    ui.close_menu();
                }
                if ui
                    .button(format!("Instrument Change... ({mod_key}+I)"))
                    .clicked()
                {
                    self.open_track_effects_with_focus(false, TrackEffectFocus::Instrument);
                    ui.close_menu();
                }
                if ui
                    .button(format!("Volume (Velocity) Change... ({mod_key}+H)"))
                    .clicked()
                {
                    self.open_track_effects_with_focus(false, TrackEffectFocus::Volume);
                    ui.close_menu();
                }
                let ctrl_lbl = if cfg!(target_os = "macos") {
                    "Controller Change...".to_string()
                } else {
                    format!("Controller Change... ({mod_key}+Q)")
                };
                if ui.button(ctrl_lbl).clicked() {
                    self.open_track_effects_with_focus(false, TrackEffectFocus::Controller);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("Stroke Down ({mod_key}+D)")).clicked() {
                    self.current_editor_mut().toggle_track_stroke(true);
                    ui.close_menu();
                }
                if ui.button(format!("Stroke Up ({mod_key}+U)")).clicked() {
                    self.current_editor_mut().toggle_track_stroke(false);
                    ui.close_menu();
                }
            });
            ui.separator();
            let has_selection = self.current_editor().selection.is_some();
            if ui
                .add_enabled(
                    has_selection,
                    egui::Button::new(format!("Alternate-Time Region... ({mod_key}+W)")),
                )
                .on_disabled_hover_text("Select at least 1 space first")
                .clicked()
            {
                self.open_atr_dialog();
                ui.close_menu();
            }
        });

        ui.menu_button("Track", |ui| {
            if ui.button(format!("Track Properties... ({mod_key}+A)")).clicked() {
                let ti = self.current_editor().cursor.track_idx;
                self.open_track_properties(ti);
                ui.close_menu();
            }
            if ui.button("Track Effects at Cursor (F)...").clicked() {
                self.open_track_effects(false);
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Add Track...").clicked() {
                self.open_add_track_dialog();
                ui.close_menu();
            }
            if ui.button("Move / Delete Tracks...").clicked() {
                self.dialog = ActiveDialog::MoveTracks;
                ui.close_menu();
            }
            let can_merge = self.current_editor().song.tracks.len() >= 2;
            if ui
                .add_enabled(can_merge, egui::Button::new("Merge Tracks..."))
                .clicked()
            {
                self.open_merge_tracks_dialog();
                ui.close_menu();
            }
        });
    }

    fn render_tab_bar(
        &mut self,
        ctx: &Context,
        bg_chrome: Color32,
        surface: Color32,
        border_c: Color32,
        accent_c: Color32,
        text_fg: Color32,
        muted_fg: Color32,
    ) {
        let show_tab_bar = self.tabs.len() > 1;
        let anim_t = ctx.animate_value_with_time(
            egui::Id::new("rabit_tab_bar_anim"),
            if show_tab_bar { 1.0 } else { 0.0 },
            0.14,
        );
        if anim_t <= 0.01 {
            return;
        }
        if anim_t < 0.999 && show_tab_bar {
            ctx.request_repaint();
        } else if anim_t > 0.01 && !show_tab_bar {
            ctx.request_repaint();
        }

        let bar_h = (28.0 * anim_t).round().max(1.0);
        let tab_bg_inactive = Color32::from_rgb(
            surface.r().saturating_sub(8),
            surface.g().saturating_sub(8),
            surface.b().saturating_sub(8),
        );

        enum TabBarAction {
            None,
            Select(usize),
            Close(usize),
            CloseOthers(usize),
            Swap(usize, usize),
        }

        let mut pending = TabBarAction::None;

        egui::TopBottomPanel::top("rabit_tab_bar")
            .exact_height(bar_h)
            .frame(
                egui::Frame::new()
                    .fill(bg_chrome)
                    .stroke(Stroke::new(1.0_f32, border_c))
                    .inner_margin(egui::Margin::symmetric(6, 0)),
            )
            .show(ctx, |ui| {
                if anim_t < 0.5 {
                    return;
                }
                let avail_rect = ui.max_rect();
                let tab_gap = 4.0_f32;
                let min_tab_w = 112.0_f32;
                let max_tab_w = 192.0_f32;

                let tab_widths: Vec<f32> = self
                    .tabs
                    .iter()
                    .map(|doc| {
                        let label = format!("{} {}", doc.first_track_emoji(), doc.display_name());
                        let g = ui.painter().layout_no_wrap(
                            label,
                            FontId::proportional(12.0),
                            text_fg,
                        );
                        (g.size().x + 36.0).clamp(min_tab_w, max_tab_w)
                    })
                    .collect();

                let total_tabs_w: f32 = tab_widths.iter().sum::<f32>()
                    + (self.tabs.len().saturating_sub(1) as f32) * tab_gap;
                let arrow_w = 22.0_f32;
                let needs_scroll = total_tabs_w > avail_rect.width();
                let strip_left = if needs_scroll {
                    avail_rect.left() + arrow_w + 2.0
                } else {
                    avail_rect.left()
                };
                let strip_right = if needs_scroll {
                    avail_rect.right() - arrow_w - 2.0
                } else {
                    avail_rect.right()
                };
                let strip_w = (strip_right - strip_left).max(1.0);
                let max_scroll = (total_tabs_w - strip_w).max(0.0);
                if self.ensure_active_tab_visible {
                    self.ensure_active_tab_visible = false;
                    let mut acc = 0.0_f32;
                    for (i, &tw) in tab_widths.iter().enumerate() {
                        if i == self.active_tab {
                            let tab_left = acc;
                            let tab_right = acc + tw;
                            if tab_left < self.tab_scroll_offset {
                                self.tab_scroll_offset = tab_left;
                            } else if tab_right > self.tab_scroll_offset + strip_w {
                                self.tab_scroll_offset = tab_right - strip_w;
                            }
                            break;
                        }
                        acc += tw + tab_gap;
                    }
                }
                self.tab_scroll_offset = self.tab_scroll_offset.clamp(0.0, max_scroll);

                if needs_scroll {
                    let left_rect = Rect::from_min_max(
                        Pos2::new(avail_rect.left(), avail_rect.top() + 3.0),
                        Pos2::new(avail_rect.left() + arrow_w, avail_rect.bottom() - 3.0),
                    );
                    let l_resp = ui.allocate_rect(left_rect, Sense::click());
                    let l_en = self.tab_scroll_offset > 0.5;
                    if l_resp.hovered() && l_en {
                        ui.painter().rect_filled(left_rect, CornerRadius::same(3), surface);
                    }
                    ui.painter().text(
                        left_rect.center(),
                        Align2::CENTER_CENTER,
                        icon::CARET_LEFT,
                        FontId::proportional(13.0),
                        if l_en { text_fg } else { muted_fg },
                    );
                    if l_resp.clicked() && l_en {
                        self.tab_scroll_offset = (self.tab_scroll_offset - 120.0).max(0.0);
                    }

                    let right_rect = Rect::from_min_max(
                        Pos2::new(avail_rect.right() - arrow_w, avail_rect.top() + 3.0),
                        Pos2::new(avail_rect.right(), avail_rect.bottom() - 3.0),
                    );
                    let r_resp = ui.allocate_rect(right_rect, Sense::click());
                    let r_en = self.tab_scroll_offset < max_scroll - 0.5;
                    if r_resp.hovered() && r_en {
                        ui.painter().rect_filled(right_rect, CornerRadius::same(3), surface);
                    }
                    ui.painter().text(
                        right_rect.center(),
                        Align2::CENTER_CENTER,
                        icon::CARET_RIGHT,
                        FontId::proportional(13.0),
                        if r_en { text_fg } else { muted_fg },
                    );
                    if r_resp.clicked() && r_en {
                        self.tab_scroll_offset =
                            (self.tab_scroll_offset + 120.0).min(max_scroll);
                    }
                }

                let strip_rect = Rect::from_min_max(
                    Pos2::new(strip_left, avail_rect.top()),
                    Pos2::new(strip_right, avail_rect.bottom()),
                );
                if ui.rect_contains_pointer(strip_rect) {
                    let wheel = ctx.input(|i| i.raw_scroll_delta.y + i.raw_scroll_delta.x);
                    if wheel.abs() > 0.1 && max_scroll > 0.0 {
                        self.tab_scroll_offset =
                            (self.tab_scroll_offset - wheel * 0.8).clamp(0.0, max_scroll);
                    }
                }

                let clip_painter = ui.painter().with_clip_rect(strip_rect);
                let now = Instant::now();
                let mut x_cursor = strip_left - self.tab_scroll_offset;
                let mut tab_ranges: Vec<(usize, f32, f32)> = Vec::with_capacity(self.tabs.len());

                for idx in 0..self.tabs.len() {
                    let w = tab_widths[idx];
                    let x0 = x_cursor;
                    let x1 = x0 + w;
                    x_cursor = x1 + tab_gap;
                    tab_ranges.push((idx, x0, x1));

                    if x1 < strip_left || x0 > strip_right {
                        continue;
                    }

                    let tab_rect = Rect::from_min_max(
                        Pos2::new(x0, avail_rect.top() + 3.0),
                        Pos2::new(x1, avail_rect.bottom()),
                    );
                    let close_rect = Rect::from_center_size(
                        Pos2::new(tab_rect.right() - 12.0, tab_rect.center().y),
                        Vec2::new(16.0, 16.0),
                    );
                    let body_rect = Rect::from_min_max(
                        tab_rect.min,
                        Pos2::new(close_rect.left() - 2.0, tab_rect.max.y),
                    );

                    let vis_tab = tab_rect.intersect(strip_rect);
                    let vis_body = body_rect.intersect(strip_rect);
                    let vis_close = close_rect.intersect(strip_rect);

                    let close_resp = ui.interact(
                        vis_close,
                        ui.id().with(("tab_close", self.tabs[idx].id)),
                        Sense::click(),
                    );
                    let tab_resp = ui.interact(
                        vis_body,
                        ui.id().with(("tab_body", self.tabs[idx].id)),
                        Sense::click_and_drag(),
                    );

                    let is_active = idx == self.active_tab;
                    let is_hovered = tab_resp.hovered() || close_resp.hovered();
                    let flash_alpha = self.tabs[idx]
                        .highlight_until
                        .and_then(|until| {
                            if until > now {
                                ctx.request_repaint();
                                Some((until - now).as_secs_f32() / 1.2)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0.0);

                    let fill = if is_active {
                        surface
                    } else if is_hovered {
                        Color32::from_rgb(
                            tab_bg_inactive.r().saturating_add(10),
                            tab_bg_inactive.g().saturating_add(10),
                            tab_bg_inactive.b().saturating_add(10),
                        )
                    } else {
                        tab_bg_inactive
                    };

                    let tab_rounding = CornerRadius {
                        nw: 5,
                        ne: 5,
                        sw: 0,
                        se: 0,
                    };
                    clip_painter.rect_filled(vis_tab, tab_rounding, fill);
                    clip_painter.rect_stroke(
                        vis_tab,
                        tab_rounding,
                        Stroke::new(1.0_f32, border_c),
                        StrokeKind::Inside,
                    );

                    if is_active {
                        let top_bar = Rect::from_min_max(
                            Pos2::new(vis_tab.left() + 1.0, vis_tab.top()),
                            Pos2::new(vis_tab.right() - 1.0, vis_tab.top() + 2.5),
                        );
                        clip_painter.rect_filled(top_bar, CornerRadius::ZERO, accent_c);
                    }
                    if flash_alpha > 0.01 {
                        let a = (flash_alpha.clamp(0.0, 1.0) * 140.0) as u8;
                        let flash_col = Color32::from_rgba_unmultiplied(
                            accent_c.r(),
                            accent_c.g(),
                            accent_c.b(),
                            a,
                        );
                        clip_painter.rect_stroke(
                            vis_tab,
                            tab_rounding,
                            Stroke::new(2.0_f32, flash_col),
                            StrokeKind::Inside,
                        );
                    }

                    let title_str = format!(
                        "{} {}",
                        self.tabs[idx].first_track_emoji(),
                        self.tabs[idx].display_name()
                    );
                    let fg = if is_active { text_fg } else { muted_fg };
                    let text_clip = Rect::from_min_max(
                        Pos2::new((tab_rect.left() + 8.0).max(strip_rect.left()), tab_rect.top()),
                        Pos2::new((close_rect.left() - 4.0).min(strip_rect.right()), tab_rect.bottom()),
                    );
                    let galley = clip_painter.layout_no_wrap(
                        title_str,
                        FontId::proportional(12.0),
                        fg,
                    );
                    let text_pos = Pos2::new(
                        tab_rect.left() + 8.0,
                        tab_rect.center().y - galley.size().y * 0.5,
                    );
                    let clipped = galley.size().x > text_clip.width().max(1.0);
                    clip_painter
                        .with_clip_rect(text_clip)
                        .galley(text_pos, galley, fg);

                    // Fade overflowing title text gracefully into tab fill instead of hard clipping
                    if clipped && text_clip.width() > 24.0 {
                        let fade_w = 18.0_f32.min(text_clip.width() * 0.45);
                        let f_left = text_clip.right() - fade_w;
                        let f_right = text_clip.right();
                        let f_top = text_clip.top() + 3.0;
                        let f_bot = text_clip.bottom() - 1.0;

                        let mut mesh = egui::Mesh::default();
                        let t_left = Color32::TRANSPARENT;
                        let t_right = fill;
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: Pos2::new(f_left, f_top),
                            uv: egui::epaint::WHITE_UV,
                            color: t_left,
                        });
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: Pos2::new(f_right, f_top),
                            uv: egui::epaint::WHITE_UV,
                            color: t_right,
                        });
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: Pos2::new(f_right, f_bot),
                            uv: egui::epaint::WHITE_UV,
                            color: t_right,
                        });
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: Pos2::new(f_left, f_bot),
                            uv: egui::epaint::WHITE_UV,
                            color: t_left,
                        });
                        mesh.add_triangle(0, 1, 2);
                        mesh.add_triangle(0, 2, 3);
                        clip_painter
                            .with_clip_rect(text_clip)
                            .add(egui::Shape::mesh(mesh));
                    }

                    if close_resp.hovered() {
                        clip_painter.rect_filled(
                            vis_close,
                            CornerRadius::same(3),
                            Color32::from_rgba_unmultiplied(0xEF, 0x44, 0x44, 48),
                        );
                    }
                    clip_painter.text(
                        close_rect.center(),
                        Align2::CENTER_CENTER,
                        icon::X,
                        FontId::proportional(10.5),
                        if close_resp.hovered() {
                            Color32::from_rgb(0xEF, 0x44, 0x44)
                        } else if is_active {
                            text_fg
                        } else {
                            muted_fg
                        },
                    );

                    let close_mid = close_resp.middle_clicked();
                    let close_clicked = close_resp.on_hover_text(format!("Close tab ({})", sc("Ctrl+W"))).clicked();
                    if close_clicked || tab_resp.middle_clicked() || close_mid {
                        pending = TabBarAction::Close(idx);
                    } else if tab_resp.clicked() {
                        pending = TabBarAction::Select(idx);
                    }

                    if tab_resp.drag_started_by(egui::PointerButton::Primary) {
                        self.dragging_tab = Some(idx);
                        self.active_tab = idx;
                    }

                    tab_resp.context_menu(|ui| {
                        if ui.button("Close").clicked() {
                            pending = TabBarAction::Close(idx);
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(self.tabs.len() > 1, egui::Button::new("Close Other Tabs"))
                            .clicked()
                        {
                            pending = TabBarAction::CloseOthers(idx);
                            ui.close_menu();
                        }
                    });
                }

                if let Some(drag_idx) = self.dragging_tab {
                    if ctx.input(|i| i.pointer.primary_down()) {
                        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                            for &(target_idx, x0, x1) in &tab_ranges {
                                if target_idx != drag_idx && pos.x >= x0 && pos.x <= x1 {
                                    let mid = (x0 + x1) * 0.5;
                                    let cross = (target_idx < drag_idx && pos.x < mid + 6.0)
                                        || (target_idx > drag_idx && pos.x > mid - 6.0);
                                    if cross {
                                        pending = TabBarAction::Swap(drag_idx, target_idx);
                                        break;
                                    }
                                }
                            }
                        }
                    } else {
                        self.dragging_tab = None;
                    }
                }
            });

        match pending {
            TabBarAction::None => {}
            TabBarAction::Select(idx) => {
                if idx < self.tabs.len() {
                    self.active_tab = idx;
                }
            }
            TabBarAction::Close(idx) => self.request_close_tab(idx),
            TabBarAction::CloseOthers(idx) => self.close_other_tabs(idx),
            TabBarAction::Swap(a, b) => {
                if a < self.tabs.len() && b < self.tabs.len() && a != b {
                    self.tabs.swap(a, b);
                    self.active_tab = b;
                    self.dragging_tab = Some(b);
                }
            }
        }
    }
}

impl eframe::App for RabitApp {
    fn raw_input_hook(&mut self, ctx: &Context, raw_input: &mut egui::RawInput) {
        let dialog_open = !matches!(self.dialog, ActiveDialog::None);
        if dialog_open || ctx.wants_keyboard_input() {
            self.pending_tab_cycle = 0;
            return;
        }
        let mut tab_cycle: i8 = 0;
        raw_input.events.retain(|ev| {
            if let Event::Key {
                key: Key::Tab,
                pressed,
                repeat,
                modifiers,
                ..
            } = ev
            {
                if modifiers.ctrl || modifiers.command {
                    if *pressed && !*repeat {
                        tab_cycle = if modifiers.shift { -1 } else { 1 };
                    }
                    return false;
                }
            }
            true
        });
        if tab_cycle != 0 {
            self.pending_tab_cycle = tab_cycle;
        }
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        self.process_native_menu(ctx);

        if let Some(rx) = &self.ipc_rx {
            let mut incoming = Vec::new();
            while let Ok(cmd) = rx.try_recv() {
                incoming.push(cmd);
            }
            if !incoming.is_empty() {
                let mut should_focus = false;
                let mut paths_to_open = Vec::new();
                for cmd in incoming {
                    if cmd.focus {
                        should_focus = true;
                    }
                    paths_to_open.extend(cmd.paths);
                }
                if should_focus {
                    bring_app_to_foreground(ctx);
                }
                for p in paths_to_open {
                    self.open_path(p);
                }
            }
        }

        self.handle_dropped_files(ctx);

        if self.last_theme_name != self.options.active_theme_name {
            apply_theme_to_egui(ctx, &self.options.active_colors());
            self.last_theme_name = self.options.active_theme_name.clone();
        }

        let playback = self.midi.snapshot();
        if playback.is_playing {
            ctx.request_repaint_after(Duration::from_millis(20));
        } else if self.was_playing {
            self.was_playing = false;
            self.playback_mode_all = None;
            let target_idx = self
                .playback_tab_id
                .and_then(|id| self.tabs.iter().position(|t| t.id == id))
                .unwrap_or(self.active_tab);
            self.playback_tab_id = None;
            if self.options.rewind_on_stop {
                if let Some((start_ti, start_sp)) = self.playback_start_pos.take() {
                    let doc = &mut self.tabs[target_idx];
                    let ti = start_ti.min(doc.editor.song.tracks.len().saturating_sub(1));
                    doc.editor
                        .set_cursor(ti, start_sp, doc.editor.cursor.visual_string);
                    doc.scroll.scroll_to_cursor = true;
                }
            } else {
                let doc = &mut self.tabs[target_idx];
                if let Some(tr) = doc.editor.current_track() {
                    let end_sp = tr.plain_to_track_space(playback.current_plain_space);
                    doc.editor.set_cursor(
                        doc.editor.cursor.track_idx,
                        end_sp,
                        doc.editor.cursor.visual_string,
                    );
                    doc.scroll.scroll_to_cursor = true;
                }
                self.playback_start_pos = None;
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            let dirty = self.dirty_tab_indices();
            if !dirty.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                let first = dirty[0];
                self.active_tab = first;
                self.dialog = ActiveDialog::ConfirmExit {
                    doc_name: self.tabs[first].base_name(),
                    dirty_count: dirty.len(),
                };
            }
        }

        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        #[cfg(not(target_os = "macos"))]
        handle_borderless_window_resize(ctx, is_maximized);

        let doc_name = self.current_doc().display_name();
        let window_title = format!("{doc_name} — Downstroke");
        if self.last_window_title != window_title {
            self.last_window_title = window_title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(window_title));
        }

        self.handle_global_shortcuts(ctx);

        let colors = self.options.active_colors();
        let bg_chrome = ThemeColors::c(colors.chrome_bg);
        let surface = ThemeColors::c(colors.chrome_surface);
        let border_c = ThemeColors::c(colors.chrome_border);
        let accent_c = ThemeColors::c(colors.accent);
        let icon_fg = ThemeColors::contrast_fg(colors.chrome_surface);
        #[cfg_attr(target_os = "macos", allow(unused_variables))]
        let title_fg = ThemeColors::contrast_fg(colors.chrome_bg);
        let title_muted = ThemeColors::contrast_fg_muted(colors.chrome_bg);
        let text_fg = ThemeColors::c(colors.chrome_text);
        let disabled_fg = Color32::from_rgba_unmultiplied(icon_fg.r(), icon_fg.g(), icon_fg.b(), 72);

        // macOS: native traffic lights over a seamless, Logic-style unified title bar.
        #[cfg(target_os = "macos")]
        {
            let mac_title = {
                let doc = self.current_doc();
                if doc.editor.dirty {
                    format!("{} — Edited", doc.base_name())
                } else {
                    doc.base_name()
                }
            };
            render_mac_title_bar(ctx, &mac_title, bg_chrome, title_muted);
            self.render_window_menu_strip(ctx, bg_chrome, surface);
        }

        #[cfg(not(target_os = "macos"))]
        {
            // Custom Integrated Windows Title Bar + Menu Bar
            let bar_h = 34.0_f32;
            egui::TopBottomPanel::top("rabit_title_bar")
                .exact_height(bar_h)
                .frame(
                    egui::Frame::new()
                        .fill(bg_chrome)
                        .stroke(Stroke::new(1.0_f32, border_c))
                        .inner_margin(egui::Margin::ZERO),
                )
                .show(ctx, |ui| {
                    let bar_rect = ui.max_rect();

                    ui.allocate_ui_with_layout(
                        Vec2::new(bar_rect.width(), bar_h),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(10.0);

                            let brand_font = FontId::proportional(15.5);
                            let brand_galley = ui.painter().layout_no_wrap(
                                "Rabit".to_string(),
                                brand_font,
                                title_fg,
                            );
                            let logo_size = if self.logo_tex.is_some() { 20.0 } else { 0.0 };
                            let logo_gap = if self.logo_tex.is_some() { 7.0 } else { 0.0 };
                            let brand_w = logo_size + logo_gap + brand_galley.size().x + 14.0;
                            let (brand_r, brand_resp) = ui
                                .allocate_exact_size(Vec2::new(brand_w, bar_h), Sense::click_and_drag());
                            if brand_resp.double_clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                            } else if brand_resp.drag_started_by(egui::PointerButton::Primary) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }

                            let mut x_cur = brand_r.left();
                            if let Some(tex) = &self.logo_tex {
                                let img_rect = Rect::from_center_size(
                                    Pos2::new(x_cur + logo_size * 0.5, bar_rect.center().y),
                                    Vec2::splat(logo_size),
                                );
                                ui.painter().image(
                                    tex.id(),
                                    img_rect,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                                x_cur += logo_size + logo_gap;
                            }
                            let text_pos =
                                Pos2::new(x_cur, bar_rect.center().y - brand_galley.size().y * 0.5);
                            ui.painter()
                                .galley(text_pos, brand_galley.clone(), title_fg);
                            ui.painter().galley(
                                Pos2::new(text_pos.x + 0.45, text_pos.y),
                                brand_galley,
                                title_fg,
                            );

                            let menu_scope = ui.scope(|ui| {
                                ui.visuals_mut().button_frame = false;
                                ui.style_mut().text_styles.insert(
                                    egui::TextStyle::Button,
                                    FontId::proportional(13.5),
                                );
                                ui.spacing_mut().button_padding = Vec2::new(11.0, 5.0);
                                ui.spacing_mut().item_spacing.x = 10.0;
                                self.render_menus(ui, ctx);
                            });
                            let menus_right_x = menu_scope.response.rect.right();

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;

                                let (close_r, close_resp) =
                                    ui.allocate_exact_size(Vec2::new(40.0, bar_h), Sense::click());
                                if close_resp.hovered() {
                                    ui.painter().rect_filled(
                                        close_r,
                                        CornerRadius::ZERO,
                                        Color32::from_rgb(0xDC, 0x26, 0x26),
                                    );
                                }
                                ui.painter().text(
                                    close_r.center(),
                                    Align2::CENTER_CENTER,
                                    icon::X,
                                    FontId::proportional(13.0),
                                    if close_resp.hovered() { Color32::WHITE } else { title_fg },
                                );
                                if close_resp.on_hover_text("Close").clicked() {
                                    self.request_exit(ctx);
                                }

                                let (max_r, max_resp) =
                                    ui.allocate_exact_size(Vec2::new(38.0, bar_h), Sense::click());
                                if max_resp.hovered() {
                                    ui.painter().rect_filled(max_r, CornerRadius::ZERO, surface);
                                }
                                ui.painter().text(
                                    max_r.center(),
                                    Align2::CENTER_CENTER,
                                    if is_maximized { icon::COPY } else { icon::SQUARE },
                                    FontId::proportional(12.5),
                                    title_fg,
                                );
                                if max_resp
                                    .on_hover_text(if is_maximized { "Restore" } else { "Maximize" })
                                    .clicked()
                                {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                                        !is_maximized,
                                    ));
                                }

                                let (min_r, min_resp) =
                                    ui.allocate_exact_size(Vec2::new(38.0, bar_h), Sense::click());
                                if min_resp.hovered() {
                                    ui.painter().rect_filled(min_r, CornerRadius::ZERO, surface);
                                }
                                ui.painter().text(
                                    min_r.center(),
                                    Align2::CENTER_CENTER,
                                    icon::MINUS,
                                    FontId::proportional(13.0),
                                    title_fg,
                                );
                                if min_resp.on_hover_text("Minimize").clicked() {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                                }

                                let controls_left_x = ui.cursor().max.x;
                                let drag_w = (controls_left_x - menus_right_x).max(0.0);
                                let (drag_r, drag_resp) = ui.allocate_exact_size(
                                    Vec2::new(drag_w, bar_h),
                                    Sense::click_and_drag(),
                                );
                                if drag_resp.double_clicked() {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                                        !is_maximized,
                                    ));
                                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                                }

                                if drag_r.width() > 24.0 {
                                    let galley = ui.painter().layout_no_wrap(
                                        doc_name.clone(),
                                        FontId::proportional(12.5),
                                        title_muted,
                                    );
                                    let ideal_x = bar_rect.center().x - galley.size().x * 0.5;
                                    let min_x = menus_right_x + 14.0;
                                    let max_right = controls_left_x - 10.0;
                                    let draw_x = ideal_x.max(min_x);
                                    let draw_y = bar_rect.center().y - galley.size().y * 0.5;
                                    if draw_x < max_right {
                                        let clip = Rect::from_min_max(
                                            Pos2::new(min_x - 2.0, bar_rect.top()),
                                            Pos2::new(max_right, bar_rect.bottom()),
                                        );
                                        ui.painter().with_clip_rect(clip).galley(
                                            Pos2::new(draw_x, draw_y),
                                            galley,
                                            title_muted,
                                        );
                                    }
                                }
                            });
                        },
                    );
                });
        }

        #[cfg(not(target_os = "macos"))]
        {
        // Studio Toolbar (Original TabIt or Modern Rabit)
        if self.options.modern_toolbar != self.last_modern_toolbar {
            ctx.memory_mut(|mem| mem.close_popup());
            self.last_modern_toolbar = self.options.modern_toolbar;
        }
            let show_labels = self.options.display_toolbar_labels;
            let btn_h = if show_labels { 38.0 } else { 24.0 };
            let lbl_opt = |s: &'static str| show_labels.then_some(s);
            let accent_fg = ThemeColors::contrast_fg(colors.accent);
        if self.options.modern_toolbar {
            self.render_modern_toolbar(
                ctx,
                &playback,
                bg_chrome,
                surface,
                border_c,
                accent_c,
                accent_fg,
                text_fg,
                icon_fg,
                disabled_fg,
            );
        } else {
            egui::TopBottomPanel::top("rabit_toolbar")
                .frame(
                    egui::Frame::new()
                        .fill(bg_chrome)
                        .stroke(Stroke::new(1.0_f32, border_c))
                        .inner_margin(egui::Margin::symmetric(8, 4)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = if show_labels { 6.0 } else { 3.0 };

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("New"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            "New Song (Ctrl+N)",
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::FILE_PLUS,
                                    FontId::proportional(15.0),
                                    icon_fg,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.dialog = ActiveDialog::NewSong {
                                spaces_per_bar: 16,
                                num_bars: 8,
                                tempo: 120,
                            };
                        }

                        let open_tint = Color32::from_rgb(0xEB, 0xE6, 0xA9);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Open"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            "Open .tbt (Ctrl+O)",
                            |p, rect, _| {
                                paint_duotone_icon(
                                    p,
                                    rect.center(),
                                    icon::FOLDER_OPEN,
                                    15.0,
                                    open_tint,
                                    true,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.open_tbt_dialog();
                        }

                        let save_tint = Color32::from_rgb(0x54, 0x54, 0xE9);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Save"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            "Save .tbt (Ctrl+S)",
                            |p, rect, _| {
                                paint_duotone_icon(
                                    p,
                                    rect.center(),
                                    icon::FLOPPY_DISK,
                                    15.0,
                                    save_tint,
                                    false,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.save_tbt(false);
                        }

                        ui.separator();

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Info"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                        if cfg!(target_os = "macos") {
                            "Title & Comments... (Cmd+L)"
                        } else {
                            "Title & Comments... (Ctrl+L)"
                        },
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::NOTE_PENCIL,
                                    FontId::proportional(15.0),
                                    icon_fg,
                                );
                            },
                        )
                        .clicked()
                        {
                        self.open_title_comments_dialog();
                        }

                        ui.separator();

                        let can_copy = self.current_editor().has_copyable_content();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Cut"),
                            can_copy,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_copy { text_fg } else { disabled_fg },
                            "Cut (Ctrl+X)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::SCISSORS,
                                    FontId::proportional(15.0),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().copy(true);
                        }

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Copy"),
                            can_copy,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_copy { text_fg } else { disabled_fg },
                            "Copy (Ctrl+C)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::COPY,
                                    FontId::proportional(15.0),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().copy(false);
                        }

                        let can_paste = self.current_editor().has_valid_clipboard();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Paste"),
                            can_paste,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_paste { text_fg } else { disabled_fg },
                            "Paste (Ctrl+V)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::CLIPBOARD,
                                    FontId::proportional(15.0),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.trigger_paste();
                        }

                        let can_undo = !self.current_editor().undo_stack.is_empty();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Undo"),
                            can_undo,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_undo { text_fg } else { disabled_fg },
                            "Undo (Ctrl+Z)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROW_COUNTER_CLOCKWISE,
                                    FontId::proportional(15.0),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().undo();
                        }

                        let can_redo = !self.current_editor().redo_stack.is_empty();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Redo"),
                            can_redo,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_redo { text_fg } else { disabled_fg },
                            "Redo (Ctrl+Y)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROW_CLOCKWISE,
                                    FontId::proportional(15.0),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().redo();
                        }

                        ui.separator();

                        let green_play = Color32::from_rgb(0x22, 0xC5, 0x5E);
                        let green_active_bg = Color32::from_rgba_unmultiplied(0x22, 0xC5, 0x5E, 42);
                        let active_is_playing =
                            playback.is_playing && Some(self.current_doc().id) == self.playback_tab_id;
                        let play_track_active =
                            active_is_playing && self.playback_mode_all == Some(false);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Play"),
                            true,
                            play_track_active,
                            surface,
                            green_active_bg,
                            green_play,
                            text_fg,
                            "Play Current Track (F5)",
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(15.0),
                                    green_play,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.start_play(true);
                        }

                        let play_all_active =
                            active_is_playing && self.playback_mode_all == Some(true);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(32.0, btn_h),
                            lbl_opt("Play All"),
                            true,
                            play_all_active,
                            surface,
                            green_active_bg,
                            green_play,
                            text_fg,
                            "Play All Tracks (F6)",
                            |p, rect, _| {
                                let c = rect.center();
                                p.text(
                                    Pos2::new(c.x - 4.0, c.y),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(13.5),
                                    green_play,
                                );
                                p.text(
                                    Pos2::new(c.x + 4.0, c.y),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(13.5),
                                    green_play,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.start_play(false);
                        }

                        let red_stop = Color32::from_rgb(0xEF, 0x44, 0x44);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Stop"),
                            playback.is_playing,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if playback.is_playing { text_fg } else { disabled_fg },
                            "Stop Playback (F8)",
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::STOP,
                                    FontId::proportional(15.0),
                                    if en { red_stop } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.stop_playback_now(true);
                        }

                        ui.separator();

                        let preview_mode = self.current_editor().play_while_editing;
                        let preview_on = !matches!(preview_mode, PlayWhileEditingMode::Off);
                        let preview_tip = match preview_mode {
                            PlayWhileEditingMode::Off => "Preview While Editing: Off (click to change)",
                            PlayWhileEditingMode::CurrentTrack => {
                                "Preview While Editing: Current Track (click to change)"
                            }
                            PlayWhileEditingMode::AllTracks => {
                                "Preview While Editing: All Tracks (click to change)"
                            }
                        };
                        let preview_resp = toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Preview"),
                            true,
                            preview_on,
                            surface,
                            accent_c,
                            accent_c,
                            if preview_on { accent_fg } else { text_fg },
                            preview_tip,
                            |p, rect, _| {
                                let g = if preview_on { icon::EAR } else { icon::EAR_SLASH };
                                let col = if preview_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    g,
                                    FontId::proportional(15.0),
                                    col,
                                );
                            },
                        );
                        let preview_popup_id = ui.make_persistent_id("preview_mode_popup");
                        if preview_resp.clicked() {
                            ui.memory_mut(|mem| mem.toggle_popup(preview_popup_id));
                        }
                        egui::popup_below_widget(
                            ui,
                            preview_popup_id,
                            &preview_resp,
                            egui::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                ui.set_min_width(145.0);
                                let ed = self.current_editor_mut();
                                if ui
                                    .selectable_label(
                                        matches!(ed.play_while_editing, PlayWhileEditingMode::Off),
                                        "Preview: Off",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::Off;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                                if ui
                                    .selectable_label(
                                        matches!(
                                            ed.play_while_editing,
                                            PlayWhileEditingMode::CurrentTrack
                                        ),
                                        "Preview: Current Track",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::CurrentTrack;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                                if ui
                                    .selectable_label(
                                        matches!(
                                            ed.play_while_editing,
                                            PlayWhileEditingMode::AllTracks
                                        ),
                                        "Preview: All Tracks",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::AllTracks;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                            },
                        );

                        ui.separator();

                        let cur_bpm = if active_is_playing {
                            playback.current_bpm.clamp(30, 500)
                        } else {
                        self.cached_cursor_timing().2
                        };
                        let init_bpm = self.current_editor().song.initial_tempo.clamp(30, 500);
                        let disp_bpm = if self.toolbar_show_initial_tempo {
                            init_bpm
                        } else {
                            cur_bpm
                        };
                        let tempo_tip = if self.toolbar_show_initial_tempo {
                            format!(
                                "Song Original Tempo: {init_bpm} BPM (Current: {cur_bpm} BPM)\nLeft-click: Tempo & Tap Tempo...\nRight-click: switch to current tempo"
                            )
                        } else {
                            format!(
                                "Current Tempo: {cur_bpm} BPM (Song Start: {init_bpm} BPM)\nLeft-click: Tempo & Tap Tempo...\nRight-click: switch to song original tempo"
                            )
                        };
                        let tempo_resp = if show_labels {
                            toolbar_icon_btn(
                                ui,
                                Vec2::new(62.0, btn_h),
                                Some("Tempo"),
                                true,
                                false,
                                surface,
                                accent_c,
                                border_c,
                                text_fg,
                                &tempo_tip,
                                |p, rect, _| {
                                    p.text(
                                        rect.center(),
                                        Align2::CENTER_CENTER,
                                        format!("{disp_bpm} BPM"),
                                        FontId::proportional(11.5),
                                        text_fg,
                                    );
                                },
                            )
                        } else {
                            ui.add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{disp_bpm} BPM"))
                                        .size(12.0)
                                        .strong()
                                        .color(text_fg),
                                )
                                .fill(surface)
                                .min_size(Vec2::new(62.0, 24.0)),
                            )
                            .on_hover_text(&tempo_tip)
                        };
                        if tempo_resp.secondary_clicked() {
                            self.toolbar_show_initial_tempo = !self.toolbar_show_initial_tempo;
                        } else if tempo_resp.clicked() {
                            let at_song_start = self.current_editor().cursor.space_idx == 0;
                            self.dialog = ActiveDialog::Tempo {
                                bpm: disp_bpm.clamp(30, 500),
                                apply_initial: self.toolbar_show_initial_tempo || at_song_start,
                                last_tap: None,
                                tap_intervals: Vec::new(),
                            };
                        }

                        let metro_on = self.options.metronome_enabled;
                        let metro_tip = if metro_on {
                        "Metronome: On (F11 to toggle)"
                        } else {
                        "Metronome: Off (F11 to toggle)"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Met."),
                            true,
                            metro_on,
                            surface,
                            accent_c,
                            accent_c,
                            if metro_on { accent_fg } else { text_fg },
                            metro_tip,
                            |p, rect, _| {
                                let col = if metro_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::METRONOME,
                                    FontId::proportional(15.0),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.toggle_metronome();
                        }

                        let rewind_on = self.options.rewind_on_stop;
                        let rewind_tip = if rewind_on {
                        "Rewind on Stop: On (F9 to toggle)"
                        } else {
                        "Rewind on Stop: Off (F9 to toggle)"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Return"),
                            true,
                            rewind_on,
                            surface,
                            accent_c,
                            accent_c,
                            if rewind_on { accent_fg } else { text_fg },
                            rewind_tip,
                            |p, rect, _| {
                                let col = if rewind_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::SKIP_BACK,
                                    FontId::proportional(15.0),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.options.rewind_on_stop = !self.options.rewind_on_stop;
                            self.options.save();
                        }

                        let play_repeats = !self.current_editor().ignore_repeats_on_playback;
                        let rep_tip = if play_repeats {
                            "Playing repeats"
                        } else {
                            "Ignoring repeats"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(26.0, btn_h),
                            lbl_opt("Repeat"),
                            true,
                            play_repeats,
                            surface,
                            accent_c,
                            accent_c,
                            if play_repeats { accent_fg } else { text_fg },
                            rep_tip,
                            |p, rect, _| {
                                let col = if play_repeats { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROWS_COUNTER_CLOCKWISE,
                                    FontId::proportional(15.0),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            let ed = self.current_editor_mut();
                            ed.ignore_repeats_on_playback = !ed.ignore_repeats_on_playback;
                        }
                    });
                });
            }
        }
        // macOS: Logic Pro-style control bar.
        #[cfg(target_os = "macos")]
        {
            // Studio Toolbar (compact icon-only or labeled when enabled in General options)
            // Below this width the labeled bar would wrap onto a second row, so show icons only.
            let show_labels =
                self.options.display_toolbar_labels && ctx.screen_rect().width() >= MAC_BAR_LABELS_MIN_W;
            let btn_h = if show_labels { MAC_BAR_LABELED_H } else { 30.0 };
            // File and edit buttons share one width so they sit at an even pitch.
            let edit_w = if show_labels { 46.0 } else { 34.0 };
            let ctl_w = if show_labels { 53.0 } else { 34.0 };
            let lbl_opt = |s: &'static str| show_labels.then_some(s);
            let accent_fg = ThemeColors::contrast_fg(colors.accent);
            let capsule_fill = dialogs::shade(bg_chrome, -9);
            let capsule_stroke = Stroke::new(1.0_f32, dialogs::shade(bg_chrome, -16));
            let paint_capsule = |ui: &egui::Ui, idx: egui::layers::ShapeIdx, start_x: f32| {
                let r = ui.min_rect();
                let rect = Rect::from_min_max(
                    Pos2::new(start_x - 3.0, r.center().y - btn_h * 0.5 - MAC_CAPSULE_PAD),
                    Pos2::new(ui.cursor().min.x - ui.spacing().item_spacing.x + 3.0, r.center().y + btn_h * 0.5 + MAC_CAPSULE_PAD),
                );
                ui.painter().set(
                    idx,
                    egui::Shape::rect_filled(rect, CornerRadius::same(7), capsule_fill),
                );
                ui.painter().rect_stroke(rect, CornerRadius::same(7), capsule_stroke, StrokeKind::Inside);
            };
            let toolbar_resp = egui::TopBottomPanel::top("rabit_toolbar")
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(bg_chrome)
                        .inner_margin(egui::Margin {
                            left: 0,
                            right: 12,
                            top: 6,
                            // Extra room between the button groups and the open tabs.
                            bottom: 12,
                        }),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = if show_labels { 4.0 } else { 2.0 };
                        // Line the first button up with the traffic lights and the File menu.
                        let first_w = if show_labels {
                            ui.painter()
                                .layout_no_wrap("New".into(), FontId::proportional(MAC_BAR_LABEL), text_fg)
                                .size()
                                .x
                        } else {
                            MAC_BAR_ICON
                        };
                        ui.add_space(MAC_BAR_TEXT_X - (edit_w - first_w) * 0.5);

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("New"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            &format!("New Song ({})", sc("Ctrl+N")),
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::FILE_PLUS,
                                    FontId::proportional(MAC_BAR_ICON),
                                    icon_fg,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.dialog = ActiveDialog::NewSong {
                                spaces_per_bar: 16,
                                num_bars: 8,
                                tempo: 120,
                            };
                        }

                        let open_tint = Color32::from_rgb(0xEB, 0xE6, 0xA9);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Open"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            &format!("Open .tbt ({})", sc("Ctrl+O")),
                            |p, rect, _| {
                                paint_duotone_icon(
                                    p,
                                    rect.center(),
                                    icon::FOLDER_OPEN,
                                    MAC_BAR_ICON,
                                    open_tint,
                                    true,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.open_tbt_dialog();
                        }

                        let save_tint = Color32::from_rgb(0x54, 0x54, 0xE9);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Save"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            &format!("Save .tbt ({})", sc("Ctrl+S")),
                            |p, rect, _| {
                                paint_duotone_icon(
                                    p,
                                    rect.center(),
                                    icon::FLOPPY_DISK,
                                    MAC_BAR_ICON,
                                    save_tint,
                                    false,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.save_tbt(false);
                        }


                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Info"),
                            true,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            text_fg,
                            "Title & Comments...",
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::NOTE_PENCIL,
                                    FontId::proportional(MAC_BAR_ICON),
                                    icon_fg,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.open_title_comments_dialog();
                        }


                        let can_copy = self.current_editor().has_copyable_content();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Cut"),
                            can_copy,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_copy { text_fg } else { disabled_fg },
                            &format!("Cut ({})", sc("Ctrl+X")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::SCISSORS,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().copy(true);
                        }

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Copy"),
                            can_copy,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_copy { text_fg } else { disabled_fg },
                            &format!("Copy ({})", sc("Ctrl+C")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::COPY,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().copy(false);
                        }

                        let can_paste = self.current_editor().has_valid_clipboard();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Paste"),
                            can_paste,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_paste { text_fg } else { disabled_fg },
                            &format!("Paste ({})", sc("Ctrl+V")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::CLIPBOARD,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.trigger_paste();
                        }

                        let can_undo = !self.current_editor().undo_stack.is_empty();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Undo"),
                            can_undo,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_undo { text_fg } else { disabled_fg },
                            &format!("Undo ({})", sc("Ctrl+Z")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROW_COUNTER_CLOCKWISE,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().undo();
                        }

                        let can_redo = !self.current_editor().redo_stack.is_empty();
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(edit_w, btn_h),
                            lbl_opt("Redo"),
                            can_redo,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if can_redo { text_fg } else { disabled_fg },
                            &format!("Redo ({})", sc("Ctrl+Y")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROW_CLOCKWISE,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.current_editor_mut().redo();
                        }

                        // Logic-style: centre the transport / LCD / mode group in the control bar.
                        let center_w_id = egui::Id::new("rabit_toolbar_center_w");
                        let center_w: f32 = ui.ctx().data(|d| d.get_temp(center_w_id)).unwrap_or(0.0);
                        let ideal_x = ui.max_rect().center().x - center_w * 0.5;
                        ui.add_space((ideal_x - ui.cursor().min.x).max(18.0));
                        let center_start_x = ui.cursor().min.x;

                        let transport_bg = ui.painter().add(egui::Shape::Noop);
                        let transport_x = ui.cursor().min.x;
                        let green_play = Color32::from_rgb(0x30, 0xD1, 0x58);
                        let green_active_bg = Color32::from_rgba_unmultiplied(0x30, 0xD1, 0x58, 48);
                        let active_is_playing =
                            playback.is_playing && Some(self.current_doc().id) == self.playback_tab_id;
                        let play_track_active =
                            active_is_playing && self.playback_mode_all == Some(false);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Play"),
                            true,
                            play_track_active,
                            surface,
                            green_active_bg,
                            green_play,
                            text_fg,
                            &format!("Play Current Track ({})", sc("F5")),
                            |p, rect, _| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if play_track_active { green_play } else { icon_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.start_play(true);
                        }

                        let play_all_active =
                            active_is_playing && self.playback_mode_all == Some(true);
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(42.0, btn_h),
                            lbl_opt("Play All"),
                            true,
                            play_all_active,
                            surface,
                            green_active_bg,
                            green_play,
                            text_fg,
                            &format!("Play All Tracks ({})", sc("F6")),
                            |p, rect, _| {
                                let c = rect.center();
                                let col = if play_all_active { green_play } else { icon_fg };
                                p.text(
                                    Pos2::new(c.x - 4.7, c.y),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(MAC_BAR_ICON * 0.9),
                                    col,
                                );
                                p.text(
                                    Pos2::new(c.x + 4.7, c.y),
                                    Align2::CENTER_CENTER,
                                    icon::PLAY,
                                    FontId::proportional(MAC_BAR_ICON * 0.9),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.start_play(false);
                        }

                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Stop"),
                            playback.is_playing,
                            false,
                            surface,
                            accent_c,
                            border_c,
                            if playback.is_playing { text_fg } else { disabled_fg },
                            &format!("Stop Playback ({})", sc("F8")),
                            |p, rect, en| {
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::STOP,
                                    FontId::proportional(MAC_BAR_ICON),
                                    if en { icon_fg } else { disabled_fg },
                                );
                            },
                        )
                        .clicked()
                        {
                            self.stop_playback_now(true);
                        }
                        paint_capsule(ui, transport_bg, transport_x);
                        ui.add_space(10.0);

                        let cur_bpm = if active_is_playing {
                            playback.current_bpm.clamp(30, 500)
                        } else {
                            self.cached_cursor_timing().2
                        };
                        let init_bpm = self.current_editor().song.initial_tempo.clamp(30, 500);
                        let disp_bpm = if self.toolbar_show_initial_tempo {
                            init_bpm
                        } else {
                            cur_bpm
                        };
                        let tempo_tip = if self.toolbar_show_initial_tempo {
                            format!(
                                "Song Original Tempo: {init_bpm} BPM (Current: {cur_bpm} BPM)\nLeft-click: Tempo & Tap Tempo...\nRight-click: switch to current tempo"
                            )
                        } else {
                            format!(
                                "Current Tempo: {cur_bpm} BPM (Song Start: {init_bpm} BPM)\nLeft-click: Tempo & Tap Tempo...\nRight-click: switch to song original tempo"
                            )
                        };
                        let lcd_bar = if active_is_playing {
                            playback.current_bar
                        } else {
                            let ed = self.current_editor();
                            let exact_plain = ed
                                .current_track()
                                .map_or(0.0, |t| t.track_space_to_plain_exact(ed.cursor.space_idx));
                            ed.song
                                .bar_number_for_plain((exact_plain + 1e-6).floor() as usize)
                        };
                        // Songs can start on a decimal tempo; later tempo changes are whole numbers.
                        let at_start = !active_is_playing && self.current_editor().cursor.space_idx == 0;
                        let lcd_bpm = fmt_bpm_display(if self.toolbar_show_initial_tempo || at_start {
                            self.current_editor().song.effective_initial_bpm()
                        } else {
                            f64::from(disp_bpm)
                        });
                        let tempo_resp = lcd_display(
                            ui,
                            lcd_bar,
                            &lcd_bpm,
                            self.toolbar_show_initial_tempo,
                            &tempo_tip,
                            btn_h,
                            capsule_fill,
                            capsule_stroke.color,
                            text_fg,
                            title_muted,
                        );
                        ui.add_space(10.0);
                        let modes_bg = ui.painter().add(egui::Shape::Noop);
                        let modes_x = ui.cursor().min.x;
                        if tempo_resp.secondary_clicked() {
                            self.toolbar_show_initial_tempo = !self.toolbar_show_initial_tempo;
                        } else if tempo_resp.clicked() {
                            let at_song_start = self.current_editor().cursor.space_idx == 0;
                            self.dialog = ActiveDialog::Tempo {
                                bpm: disp_bpm.clamp(30, 500),
                                apply_initial: self.toolbar_show_initial_tempo || at_song_start,
                                last_tap: None,
                                tap_intervals: Vec::new(),
                            };
                        }

                        let metro_on = self.options.metronome_enabled;
                        let metro_tip = if metro_on {
                            "Metronome: On (click to mute)"
                        } else {
                            "Metronome: Off (click to enable)"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Met."),
                            true,
                            metro_on,
                            surface,
                            accent_c,
                            accent_c,
                            if metro_on { accent_fg } else { text_fg },
                            metro_tip,
                            |p, rect, _| {
                                let col = if metro_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::METRONOME,
                                    FontId::proportional(MAC_BAR_ICON),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.toggle_metronome();
                        }

                        let rewind_on = self.options.rewind_on_stop;
                        let rewind_tip = if rewind_on {
                            "Rewind on Stop: On (cursor returns to playback start)"
                        } else {
                            "Rewind on Stop: Off (cursor stays at stopped position)"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Return"),
                            true,
                            rewind_on,
                            surface,
                            accent_c,
                            accent_c,
                            if rewind_on { accent_fg } else { text_fg },
                            rewind_tip,
                            |p, rect, _| {
                                let col = if rewind_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::SKIP_BACK,
                                    FontId::proportional(MAC_BAR_ICON),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            self.options.rewind_on_stop = !self.options.rewind_on_stop;
                            self.options.save();
                        }

                        let play_repeats = !self.current_editor().ignore_repeats_on_playback;
                        let cycle_yellow = Color32::from_rgb(0xF2, 0xC1, 0x4E);
                        let cycle_fg = Color32::from_rgb(0x1E, 0x1A, 0x10);
                        let rep_tip = if play_repeats {
                            "Playing repeats"
                        } else {
                            "Ignoring repeats"
                        };
                        if toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Repeat"),
                            true,
                            play_repeats,
                            surface,
                            cycle_yellow,
                            cycle_yellow,
                            if play_repeats { cycle_fg } else { text_fg },
                            rep_tip,
                            |p, rect, _| {
                                let col = if play_repeats { cycle_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    icon::ARROWS_COUNTER_CLOCKWISE,
                                    FontId::proportional(MAC_BAR_ICON),
                                    col,
                                );
                            },
                        )
                        .clicked()
                        {
                            let ed = self.current_editor_mut();
                            ed.ignore_repeats_on_playback = !ed.ignore_repeats_on_playback;
                        }

                        let preview_mode = self.current_editor().play_while_editing;
                        let preview_on = !matches!(preview_mode, PlayWhileEditingMode::Off);
                        let preview_tip = match preview_mode {
                            PlayWhileEditingMode::Off => "Preview While Editing: Off (click to change)",
                            PlayWhileEditingMode::CurrentTrack => {
                                "Preview While Editing: Current Track (click to change)"
                            }
                            PlayWhileEditingMode::AllTracks => {
                                "Preview While Editing: All Tracks (click to change)"
                            }
                        };
                        let preview_resp = toolbar_icon_btn(
                            ui,
                            Vec2::new(ctl_w, btn_h),
                            lbl_opt("Preview"),
                            true,
                            preview_on,
                            surface,
                            accent_c,
                            accent_c,
                            if preview_on { accent_fg } else { text_fg },
                            preview_tip,
                            |p, rect, _| {
                                let g = if preview_on { icon::EAR } else { icon::EAR_SLASH };
                                let col = if preview_on { accent_fg } else { icon_fg };
                                p.text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    g,
                                    FontId::proportional(MAC_BAR_ICON),
                                    col,
                                );
                            },
                        );
                        let preview_popup_id = ui.make_persistent_id("preview_mode_popup");
                        if preview_resp.clicked() {
                            ui.memory_mut(|mem| mem.toggle_popup(preview_popup_id));
                        }
                        egui::popup_below_widget(
                            ui,
                            preview_popup_id,
                            &preview_resp,
                            egui::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                ui.set_min_width(145.0);
                                let ed = self.current_editor_mut();
                                if ui
                                    .selectable_label(
                                        matches!(ed.play_while_editing, PlayWhileEditingMode::Off),
                                        "Preview: Off",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::Off;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                                if ui
                                    .selectable_label(
                                        matches!(
                                            ed.play_while_editing,
                                            PlayWhileEditingMode::CurrentTrack
                                        ),
                                        "Preview: Current Track",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::CurrentTrack;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                                if ui
                                    .selectable_label(
                                        matches!(
                                            ed.play_while_editing,
                                            PlayWhileEditingMode::AllTracks
                                        ),
                                        "Preview: All Tracks",
                                    )
                                    .clicked()
                                {
                                    ed.play_while_editing = PlayWhileEditingMode::AllTracks;
                                    ui.memory_mut(|mem| mem.close_popup());
                                }
                            },
                        );
                        paint_capsule(ui, modes_bg, modes_x);

                        let measured = ui.min_rect().right() - center_start_x;
                        if (measured - center_w).abs() > 0.5 {
                            ui.ctx().data_mut(|d| d.insert_temp(center_w_id, measured));
                            ui.ctx().request_repaint();
                        }
                    });
                });
            ctx.layer_painter(egui::LayerId::background()).hline(
                toolbar_resp.response.rect.x_range(),
                toolbar_resp.response.rect.bottom() - 0.5,
                Stroke::new(1.0_f32, border_c),
            );
        }

        // Second top row: smoothly animated Multi-Tab Bar (only visible when tabs.len() > 1)
        self.render_tab_bar(
            ctx,
            bg_chrome,
            surface,
            border_c,
            accent_c,
            text_fg,
            title_muted,
        );

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("rabit_status_bar")
            .frame(
                egui::Frame::new()
                    .fill(bg_chrome)
                    .stroke(Stroke::new(1.0_f32, border_c))
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let mut open_song_info = false;
                    let mut open_time_dialog = false;
                    let (cur_time_ms, dur_time_ms, _) = self.cached_cursor_timing();
                    let ed = self.current_editor();
                    let exact_plain = ed
                        .current_track()
                        .map_or(0.0, |t| t.track_space_to_plain_exact(ed.cursor.space_idx));
                    let plain = (exact_plain + 1e-6).floor() as usize;
                    let bar = ed.song.bar_number_for_plain(plain);

                    ui.label(format!(
                        "Track {}  |  Bar {}",
                        ed.cursor.track_idx + 1,
                        bar,
                    ));
                    ui.separator();

                    let time_resp = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "{} / {}",
                                    fmt_mmss(cur_time_ms),
                                    fmt_mmss(dur_time_ms)
                                ))
                                .monospace()
                                .size(11.5)
                                .color(text_fg),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_text(format!("Time at Cursor / Song Duration ({})", sc("Ctrl+#")));
                    if time_resp.clicked() {
                        open_time_dialog = true;
                    }
                    ui.separator();

                    let note_readout = ed
                        .current_track()
                        .and_then(|tr| {
                            if ed.cursor.visual_string >= 0
                                && ed.cursor.visual_string < tr.string_count as isize
                            {
                                let ls = EditorState::visual_to_logical(
                                    tr,
                                    ed.cursor.visual_string,
                                );
                                tr.format_cell_note_label(ed.cursor.space_idx, ls)
                            } else {
                                None
                            }
                        })
                        .unwrap_or_else(|| "—".to_string());

                    egui::Frame::new()
                        .fill(surface)
                        .stroke(Stroke::new(1.0_f32, border_c))
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(8, 1))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(note_readout)
                                    .monospace()
                                    .size(12.0)
                                    .color(text_fg),
                            );
                        });

                    if playback.is_playing {
                        ui.separator();
                        ui.colored_label(
                            Color32::from_rgb(56, 217, 192),
                            format!(
                                "PLAYING Bar {} @ {} BPM",
                                playback.current_bar, playback.current_bpm
                            ),
                        );
                    }

                    let song_info_summary = ed.song.status_info_summary();
                    let notice_text = ed.status_notice.clone();
                    let tab_id = self.current_doc().id;

                    let mut notice_display: Option<(String, f32)> = None;
                    let mut clear_expired_notice = false;
                    if let Some(msg) = notice_text {
                        let need_reset = match &self.status_notice_cache {
                            Some((cached, _)) => cached != &msg,
                            None => true,
                        };
                        if need_reset {
                            self.status_notice_cache = Some((msg.clone(), Instant::now()));
                    }
                        if let Some((_, started)) = &self.status_notice_cache {
                            let elapsed = started.elapsed().as_secs_f32();
                            if elapsed >= 5.0 {
                                clear_expired_notice = true;
                            } else {
                                let alpha = if elapsed < 4.2 {
                                    1.0
                                } else {
                                    ((5.0 - elapsed) / 0.8).clamp(0.0, 1.0)
                                };
                                notice_display = Some((msg, alpha));
                                if elapsed >= 4.1 {
                                    ctx.request_repaint();
                                } else {
                                    ctx.request_repaint_after(Duration::from_millis(120));
                                }
                            }
                        }
                    } else {
                        self.status_notice_cache = None;
                    }

                    if clear_expired_notice {
                        self.current_editor_mut().status_notice = None;
                        self.status_notice_cache = None;
                    }

                    let show_song_info =
                        notice_display.is_none() && song_info_summary.is_some();
                    let info_alpha = ctx.animate_bool_with_time(
                        egui::Id::new(("status_song_info_fade", tab_id)),
                        show_song_info,
                        0.35,
                    );
                    if show_song_info && info_alpha < 0.99 {
                        ctx.request_repaint();
                    }

                    if let Some((msg, alpha)) = notice_display {
                        ui.separator();
                        let a_u8 = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                        let col = Color32::from_rgba_unmultiplied(
                            title_muted.r(),
                            title_muted.g(),
                            title_muted.b(),
                            a_u8,
                        );
                        ui.label(egui::RichText::new(msg).size(11.5).color(col));
                    } else if let Some(summary) = song_info_summary {
                        if info_alpha > 0.02 {
                            ui.separator();
                            let a_u8 = (info_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                            let info_resp_id = ui.make_persistent_id(("status_song_info", tab_id));
                            let was_hovered = ui.ctx().memory(|m| {
                                m.data
                                    .get_temp::<bool>(info_resp_id)
                                    .unwrap_or(false)
                            });
                            let base_col = if was_hovered { accent_c } else { title_muted };
                            let col = Color32::from_rgba_unmultiplied(
                                base_col.r(),
                                base_col.g(),
                                base_col.b(),
                                a_u8,
                            );
                            let tip_mod = if cfg!(target_os = "macos") { "⌃" } else { "Ctrl+" };
                            let info_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(summary).size(11.5).color(col),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(format!(
                                    "Click to edit Title & Comments ({tip_mod}L)"
                                ));
                            ui.ctx().memory_mut(|m| {
                                m.data.insert_temp(info_resp_id, info_resp.hovered());
                            });
                            if info_resp.clicked() {
                                open_song_info = true;
                            }
                        }
                    }

                    if open_song_info {
                        self.open_title_comments_dialog();
                    }
                    if open_time_dialog {
                        self.dialog = ActiveDialog::TimeAtCursor;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(16.0);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui
                            .small_button(icon_menu_text(
                                icon::MAGNIFYING_GLASS_PLUS,
                                "",
                                icon_fg,
                                text_fg,
                                12.0,
                            ))
                            .on_hover_text("Zoom In (+5%)")
                            .clicked()
                        {
                            self.step_zoom(1);
                        }
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(format!(
                                        "{}%",
                                        (self.options.zoom * 100.0).round() as i32
                                    ))
                                    .size(11.5)
                                    .color(text_fg),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text("Click to reset zoom to 100%")
                            .clicked()
                        {
                            self.set_zoom_pct(100);
                        }
                        if ui
                            .small_button(icon_menu_text(
                                icon::MAGNIFYING_GLASS_MINUS,
                                "",
                                icon_fg,
                                text_fg,
                                12.0,
                            ))
                            .on_hover_text("Zoom Out (-5%)")
                            .clicked()
                        {
                            self.step_zoom(-1);
                        }
                    });
                });
            });

        let dialog_open = !matches!(self.dialog, ActiveDialog::None);

        // Main Central Tablature Canvas
        let mut canvas_action = CanvasAction::None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let active_idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
                let tab_id = self.tabs[active_idx].id;
                let playback_for_tab = if self.playback_tab_id == Some(tab_id) {
                    playback
                } else {
                    crate::midi::PlaybackShared::default()
                };
                let doc = &mut self.tabs[active_idx];
                canvas_action = ui
                    .push_id(tab_id, |ui| {
                        render_tab_canvas(
                            ui,
                            &mut doc.editor,
                            &self.options,
                            playback_for_tab,
                            &mut doc.scroll,
                            dialog_open,
                        )
                    })
                    .inner;
            });

        match canvas_action {
            CanvasAction::None => {}
            CanvasAction::PreviewSpace => {
                let doc = &self.tabs[self.active_tab];
                self.midi.preview_space(
                    &doc.editor.song,
                    doc.editor.cursor.track_idx,
                    doc.editor.cursor.space_idx,
                    doc.editor.play_while_editing,
                    &self.options,
                );
            }
            CanvasAction::SyncTrackMix => {
                let doc = &self.tabs[self.active_tab];
                if self.playback_tab_id.is_none() || self.playback_tab_id == Some(doc.id) {
                    let current_only = if self.playback_mode_all == Some(false) {
                        Some(doc.editor.cursor.track_idx)
                    } else {
                        None
                    };
                    self.midi.sync_track_mix(&doc.editor.song, current_only);
                }
            }
            CanvasAction::SeekPlayback(target_plain) => {
                let current_only = self.playback_mode_all == Some(false);
                self.start_play_at(current_only, target_plain, true);
            }
            CanvasAction::OpenTrackEffects => {
                self.open_track_effects(false);
            }
            CanvasAction::OpenFadeSlide => {
                self.open_fade_slide_dialog();
            }
            CanvasAction::OpenTrackProperties(ti) => {
                self.open_track_properties(ti);
            }
            CanvasAction::OpenAddTrack => {
                self.open_add_track_dialog();
            }
        }

        // Modals & Unsaved Changes / Multi-Tab Prompts
        let active_idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        let doc = &mut self.tabs[active_idx];
        #[cfg(target_os = "macos")]
        let dialog_action = if matches!(self.dialog, ActiveDialog::None) {
            mac_dialog::reset(ctx);
            DialogAction::None
        } else {
            let key = std::mem::discriminant(&self.dialog);
            let action = mac_dialog::show(ctx, key, |ctx| {
                let popup_open = ctx.memory(|m| m.any_popup_open());
                let is_error = matches!(self.dialog, ActiveDialog::Error(_));
                let action = render_active_dialog(
                    ctx,
                    &mut self.dialog,
                    &mut doc.editor,
                    &mut self.options,
                    &mut self.midi,
                    &mut doc.scroll,
                    self.logo_tex.as_ref(),
                    &mut self.logo_anim,
                );
                // Key presses go to the dialog's own window, not the main one.
                if matches!(action, DialogAction::None)
                    && !popup_open
                    && ctx.input(|i| {
                        i.key_pressed(Key::Escape) || (is_error && i.key_pressed(Key::Enter))
                    })
                {
                    self.dialog = ActiveDialog::None;
                }
                action
            });
            crate::macos::attach_dialog_windows();
            action
        };
        #[cfg(not(target_os = "macos"))]
        let dialog_action = render_active_dialog(
            ctx,
            &mut self.dialog,
            &mut doc.editor,
            &mut self.options,
            &mut self.midi,
            &mut doc.scroll,
            self.logo_tex.as_ref(),
            &mut self.logo_anim,
        );
        match dialog_action {
            DialogAction::None => {}
            DialogAction::SaveAndExit => {
                let idx = self.active_tab;
                if self.save_tab_at(idx, false) {
                    let dirty = self.dirty_tab_indices();
                    if dirty.is_empty() {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        let next = dirty[0];
                        self.active_tab = next;
                        self.dialog = ActiveDialog::ConfirmExit {
                            doc_name: self.tabs[next].base_name(),
                            dirty_count: dirty.len(),
                        };
                    }
                }
            }
            DialogAction::DiscardAndExit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            DialogAction::ConfirmSaveAll => {
                self.save_all_tabs();
            }
            DialogAction::CloseTabSaveAndClose(idx) => {
                if self.save_tab_at(idx, false) {
                    self.force_close_tab(idx);
                }
            }
            DialogAction::CloseTabDiscardAndClose(idx) => {
                self.force_close_tab(idx);
            }
            DialogAction::OpenEmbeddedSong(sample_idx) => {
                self.open_embedded_song(sample_idx);
            }
            DialogAction::CreateNewSong {
                spaces_per_bar,
                num_bars,
                tempo,
            } => {
                self.create_new_song_tab(spaces_per_bar, num_bars, tempo);
            }
            DialogAction::SwitchFromRsynthToDefault {
                play_after,
                current_track_only,
                start_plain,
                preserve_start_pos,
            } => {
                self.options.preferred_midi_port.clear();
                self.options.save();
                match self.midi.open_port("") {
                    Ok(port_name) => {
                        self.current_editor_mut().status_notice =
                            Some(format!("Switched MIDI output to default: {port_name}"));
                        if play_after {
                            self.start_play_at(
                                current_track_only,
                                start_plain,
                                preserve_start_pos,
                            );
                        }
                    }
                    Err(err) => {
                        self.dialog = ActiveDialog::Error(err);
                    }
                }
            }
            DialogAction::ImportDroppedMidi { path, as_new_song } => {
                if as_new_song {
                    self.import_midi_as_new_song_from_path(path);
                } else {
                    self.import_midi_to_current_song_from_path(path);
                }
            }
        }

        self.render_drop_overlay(ctx);

        if !is_maximized && !cfg!(target_os = "macos") {
            let fg_painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("rabit_outer_border"),
            ));
            fg_painter.rect_stroke(
                ctx.screen_rect(),
                CornerRadius::ZERO,
                Stroke::new(1.0_f32, border_c),
                StrokeKind::Inside,
            );
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.midi.stop();
        self.options.save();
    }
}

fn register_windows_emoji_fonts(fonts: &mut egui::FontDefinitions) {
    #[cfg(target_os = "windows")]
    {
        let win_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let font_dir = win_dir.join("Fonts");
        let candidates = [
            ("win_segoe_emoji", font_dir.join("seguiemj.ttf")),
            ("win_segoe_symbol", font_dir.join("seguisym.ttf")),
        ];
        for (name, path) in candidates {
            if let Ok(bytes) = std::fs::read(&path) {
                fonts
                    .font_data
                    .insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
                if let Some(prop) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                    prop.push(name.to_string());
                }
                if let Some(mono) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    mono.push(name.to_string());
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = fonts;
    }
}

#[cfg(not(target_os = "macos"))]
fn handle_borderless_window_resize(ctx: &Context, is_maximized: bool) {
    if is_maximized {
        return;
    }
    let screen = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let edge = 5.0;
    let left = pos.x <= screen.left() + edge;
    let right = pos.x >= screen.right() - edge;
    let top = pos.y <= screen.top() + edge;
    let bottom = pos.y >= screen.bottom() - edge;

    let dir = match (left, right, top, bottom) {
        (true, false, true, false) => Some((
            egui::viewport::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNorthWest,
        )),
        (false, true, true, false) => Some((
            egui::viewport::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNorthEast,
        )),
        (true, false, false, true) => Some((
            egui::viewport::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeSouthWest,
        )),
        (false, true, false, true) => Some((
            egui::viewport::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeSouthEast,
        )),
        (true, false, false, false) => Some((
            egui::viewport::ResizeDirection::West,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (false, true, false, false) => Some((
            egui::viewport::ResizeDirection::East,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (false, false, true, false) => Some((
            egui::viewport::ResizeDirection::North,
            egui::CursorIcon::ResizeVertical,
        )),
        (false, false, false, true) => Some((
            egui::viewport::ResizeDirection::South,
            egui::CursorIcon::ResizeVertical,
        )),
        _ => None,
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
        }
    }
}

impl RabitApp {
    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::too_many_arguments)]
    fn render_modern_toolbar(
        &mut self,
        ctx: &Context,
        playback: &PlaybackShared,
        bg_chrome: Color32,
        surface: Color32,
        border_c: Color32,
        accent_c: Color32,
        accent_fg: Color32,
        text_fg: Color32,
        icon_fg: Color32,
        disabled_fg: Color32,
    ) {
        let active_is_playing =
            playback.is_playing && Some(self.current_doc().id) == self.playback_tab_id;
        let play_all_active = active_is_playing && self.playback_mode_all == Some(true);
        let play_track_active = active_is_playing && self.playback_mode_all == Some(false);

        let (cursor_time_ms, dur_time_ms, cursor_bpm) = self.cached_cursor_timing();
        let (disp_bar, cur_time_ms, cur_bpm_f64) = if active_is_playing {
            let live_ms = self.cached_playback_time_ms(playback.current_plain_space);
            (
                playback.current_bar.max(1),
                live_ms,
                f64::from(playback.current_bpm.clamp(30, 500)),
            )
        } else {
            let ed = self.current_editor();
            let exact_plain = ed
                .current_track()
                .map_or(0.0, |t| t.track_space_to_plain_exact(ed.cursor.space_idx));
            let plain = (exact_plain + 1e-6).floor() as usize;
            let bar = ed.song.bar_number_for_plain(plain);
            let bpm_val = if plain == 0 {
                ed.song.effective_initial_bpm()
            } else {
                f64::from(cursor_bpm.clamp(30, 500))
            };
            (bar, cursor_time_ms, bpm_val)
        };
        let init_bpm_f64 = self.current_editor().song.effective_initial_bpm();
        let disp_bpm_f64 = if self.toolbar_show_initial_tempo {
            init_bpm_f64
        } else {
            cur_bpm_f64
        };
        let disp_bpm_u16 = disp_bpm_f64.round().clamp(30.0, 500.0) as u16;
        let can_copy = self.current_editor().has_copyable_content();
        let can_paste = self.current_editor().has_valid_clipboard();
        let can_undo = !self.current_editor().undo_stack.is_empty();
        let can_redo = !self.current_editor().redo_stack.is_empty();
        let preview_mode = self.current_editor().play_while_editing;
        let play_repeats = !self.current_editor().ignore_repeats_on_playback;
        let rewind_on = self.options.rewind_on_stop;
        let metro_on = self.options.metronome_enabled;
        let show_initial = self.toolbar_show_initial_tempo;

        let bar_h = 54.0_f32;
        let btn_w = 36.0_f32;
        let btn_gap = 2.0_f32;
        let sep_w = 13.0_f32;
        let file_w = 3.0 * btn_w + 2.0 * btn_gap;
        let clip_w = 3.0 * btn_w + 2.0 * btn_gap;
        let hist_w = 2.0 * btn_w + btn_gap;
        let info_w = btn_w;
        let full_left_w = file_w + sep_w + clip_w + sep_w + hist_w + sep_w + info_w;
        let no_clip_left_w = file_w + sep_w + hist_w + sep_w + info_w;
        let min_left_w = hist_w + sep_w + info_w;

        let center_w = 46.0 + 10.0 + 48.0 + 8.0 + 36.0 + 8.0 + 36.0 + 10.0 + 84.0;
        let time_zone_w = 176.0_f32;
        let right_pill_w = time_zone_w + 92.0;
        let opts_btn_w = 40.0_f32;
        let opts_gap = 4.0_f32;
        let right_w = right_pill_w + 8.0 + 36.0 + opts_gap + opts_btn_w;
        let min_gap = 14.0_f32;

        egui::TopBottomPanel::top("rabit_toolbar")
            .frame(
                egui::Frame::new()
                    .fill(bg_chrome)
                    .stroke(Stroke::new(1.0_f32, border_c))
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                let avail_w = ui.available_width().max(center_w);
                let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, bar_h), Sense::hover());
                let painter = ui.painter().clone();

                // Sacrifice order on narrow windows: Cut/Copy/Paste first, then New/Open/Save.
                let show_clip = full_left_w + min_gap + center_w + min_gap + right_w <= avail_w;
                let show_file =
                    show_clip || no_clip_left_w + min_gap + center_w + min_gap + right_w <= avail_w;
                let show_left_min =
                    show_file || min_left_w + min_gap + center_w + min_gap + right_w <= avail_w;
                let left_w = if show_clip {
                    full_left_w
                } else if show_file {
                    no_clip_left_w
                } else if show_left_min {
                    min_left_w
                } else {
                    0.0
                };

                let right_x = (row_rect.right() - right_w).max(row_rect.left());
                let left_end = row_rect.left() + left_w;
                let ideal_center_x = row_rect.center().x - center_w * 0.5;
                let min_center_x = left_end + if show_left_min { min_gap } else { 0.0 };
                let max_center_x = (right_x - center_w - min_gap).max(min_center_x);
                let center_x = ideal_center_x.clamp(min_center_x, max_center_x);

                // Smooth hover-fade labels for the left icon cluster (fixed slot size, zero jitter).
                let left_zone = Rect::from_min_max(
                    row_rect.left_top(),
                    Pos2::new(left_end, row_rect.bottom()),
                );
                let left_hovered = show_left_min
                    && ctx
                        .pointer_hover_pos()
                        .is_some_and(|p| left_zone.contains(p));
                let label_t = ctx.animate_bool_with_time(
                    ui.make_persistent_id("modern_tb_left_labels"),
                    left_hovered,
                    0.16,
                );

                let draw_sep = |x: f32| {
                    let sx = x + sep_w * 0.5;
                    painter.line_segment(
                        [
                            Pos2::new(sx, row_rect.top() + 14.0),
                            Pos2::new(sx, row_rect.bottom() - 14.0),
                        ],
                        Stroke::new(1.0_f32, border_c),
                    );
                };

                let mut lx = row_rect.left();
                let open_tint = Color32::from_rgb(0xEB, 0xE6, 0xA9);
                let save_tint = Color32::from_rgb(0x54, 0x54, 0xE9);

                // --- Left Group ---
                if show_file {
                    let r_new = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_new,
                        "new",
                        "New",
                        label_t,
                        true,
                        surface,
                        text_fg,
                        disabled_fg,
                        "New Song (Ctrl+N)",
                        |p, c, _| {
                            p.text(c, Align2::CENTER_CENTER, icon::FILE_PLUS, FontId::proportional(18.0), icon_fg);
                        },
                    )
                    .clicked()
                    {
                        self.dialog = ActiveDialog::NewSong {
                            spaces_per_bar: 16,
                            num_bars: 8,
                            tempo: 120,
                        };
                    }
                    lx += btn_w + btn_gap;

                    let r_open = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_open,
                        "open",
                        "Open",
                        label_t,
                        true,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Open .tbt (Ctrl+O)",
                        |p, c, _| {
                            paint_duotone_icon(p, c, icon::FOLDER_OPEN, 18.0, open_tint, true);
                        },
                    )
                    .clicked()
                    {
                        self.open_tbt_dialog();
                    }
                    lx += btn_w + btn_gap;

                    let r_save = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_save,
                        "save",
                        "Save",
                        label_t,
                        true,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Save .tbt (Ctrl+S)",
                        |p, c, _| {
                            paint_duotone_icon(p, c, icon::FLOPPY_DISK, 18.0, save_tint, false);
                        },
                    )
                    .clicked()
                    {
                        self.save_tbt(false);
                    }
                    lx += btn_w;
                    draw_sep(lx);
                    lx += sep_w;
                }

                if show_clip {
                    let r_cut = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_cut,
                        "cut",
                        "Cut",
                        label_t,
                        can_copy,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Cut (Ctrl+X)",
                        |p, c, en| {
                            p.text(
                                c,
                                Align2::CENTER_CENTER,
                                icon::SCISSORS,
                                FontId::proportional(18.0),
                                if en { icon_fg } else { disabled_fg },
                            );
                        },
                    )
                    .clicked()
                    {
                        self.current_editor_mut().copy(true);
                    }
                    lx += btn_w + btn_gap;

                    let r_copy = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_copy,
                        "copy",
                        "Copy",
                        label_t,
                        can_copy,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Copy (Ctrl+C)",
                        |p, c, en| {
                            p.text(
                                c,
                                Align2::CENTER_CENTER,
                                icon::COPY,
                                FontId::proportional(18.0),
                                if en { icon_fg } else { disabled_fg },
                            );
                        },
                    )
                    .clicked()
                    {
                        self.current_editor_mut().copy(false);
                    }
                    lx += btn_w + btn_gap;

                    let r_paste = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_paste,
                        "paste",
                        "Paste",
                        label_t,
                        can_paste,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Paste (Ctrl+V)",
                        |p, c, en| {
                            p.text(
                                c,
                                Align2::CENTER_CENTER,
                                icon::CLIPBOARD,
                                FontId::proportional(18.0),
                                if en { icon_fg } else { disabled_fg },
                            );
                        },
                    )
                    .clicked()
                    {
                        self.trigger_paste();
                    }
                    lx += btn_w;
                    draw_sep(lx);
                    lx += sep_w;
                }

                if show_left_min {
                    let r_undo = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_undo,
                        "undo",
                        "Undo",
                        label_t,
                        can_undo,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Undo (Ctrl+Z)",
                        |p, c, en| {
                            p.text(
                                c,
                                Align2::CENTER_CENTER,
                                icon::ARROW_COUNTER_CLOCKWISE,
                                FontId::proportional(18.0),
                                if en { icon_fg } else { disabled_fg },
                            );
                        },
                    )
                    .clicked()
                    {
                        self.current_editor_mut().undo();
                    }
                    lx += btn_w + btn_gap;

                    let r_redo = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_redo,
                        "redo",
                        "Redo",
                        label_t,
                        can_redo,
                        surface,
                        text_fg,
                        disabled_fg,
                        "Redo (Ctrl+Y)",
                        |p, c, en| {
                            p.text(
                                c,
                                Align2::CENTER_CENTER,
                                icon::ARROW_CLOCKWISE,
                                FontId::proportional(18.0),
                                if en { icon_fg } else { disabled_fg },
                            );
                        },
                    )
                    .clicked()
                    {
                        self.current_editor_mut().redo();
                    }
                    lx += btn_w;
                    draw_sep(lx);
                    lx += sep_w;

                    let r_info = Rect::from_min_size(Pos2::new(lx, row_rect.top()), Vec2::new(btn_w, bar_h));
                    if modern_tb_icon_btn(
                        ui,
                        r_info,
                        "info",
                        "Info",
                        label_t,
                        true,
                        surface,
                        text_fg,
                        disabled_fg,
                        if cfg!(target_os = "macos") {
                            "Title & Song Information... (Cmd+L)"
                        } else {
                            "Title & Song Information... (Ctrl+L)"
                        },
                        |p, c, _| {
                            p.text(c, Align2::CENTER_CENTER, icon::INFO, FontId::proportional(18.0), icon_fg);
                        },
                    )
                    .clicked()
                    {
                        self.open_title_comments_dialog();
                    }
                }

                // --- Center Group (Playback) ---
                let cy = row_rect.center().y;
                let mut cx = center_x;

                // Preview cycle button (Off -> Track -> All -> Off)
                let preview_rect = Rect::from_center_size(Pos2::new(cx + 23.0, cy), Vec2::new(46.0, 48.0));
                let preview_resp = ui
                    .interact(preview_rect, ui.make_persistent_id("modern_tb_preview"), Sense::click())
                    .on_hover_text(match preview_mode {
                        PlayWhileEditingMode::Off => "Preview While Editing: Off (click to cycle)",
                        PlayWhileEditingMode::CurrentTrack => {
                            "Preview While Editing: Track (click to cycle)"
                        }
                        PlayWhileEditingMode::AllTracks => {
                            "Preview While Editing: All Tracks (click to cycle)"
                        }
                    });
                let (prev_lbl, prev_on) = match preview_mode {
                    PlayWhileEditingMode::Off => ("Off", false),
                    PlayWhileEditingMode::CurrentTrack => ("Track", true),
                    PlayWhileEditingMode::AllTracks => ("All", true),
                };
                if preview_resp.hovered() {
                    painter.rect_filled(preview_rect, CornerRadius::same(8), surface);
                }
                let prev_col = if prev_on { accent_c } else { icon_fg };
                painter.text(
                    Pos2::new(preview_rect.center().x, preview_rect.center().y - 8.0),
                    Align2::CENTER_CENTER,
                    icon::HEADPHONES,
                    FontId::proportional(18.0),
                    prev_col,
                );
                painter.text(
                    Pos2::new(preview_rect.center().x, preview_rect.bottom() - 10.0),
                    Align2::CENTER_CENTER,
                    prev_lbl,
                    FontId::proportional(10.5),
                    if prev_on { text_fg } else { disabled_fg },
                );
                if preview_resp.clicked() {
                    let ed = self.current_editor_mut();
                    ed.play_while_editing = match ed.play_while_editing {
                        PlayWhileEditingMode::Off => PlayWhileEditingMode::CurrentTrack,
                        PlayWhileEditingMode::CurrentTrack => PlayWhileEditingMode::AllTracks,
                        PlayWhileEditingMode::AllTracks => PlayWhileEditingMode::Off,
                    };
                }
                cx += 46.0 + 10.0;

                // Large Play All circular button
                let play_all_d = 48.0_f32;
                let play_all_c = Pos2::new(cx + play_all_d * 0.5, cy);
                let play_all_rect = Rect::from_center_size(play_all_c, Vec2::splat(play_all_d));
                let play_all_resp = ui
                    .interact(play_all_rect, ui.make_persistent_id("modern_tb_play_all"), Sense::click())
                    .on_hover_text("Play All Tracks (F6)");
                let pa_fill = if play_all_resp.hovered() || play_all_resp.is_pointer_button_down_on() {
                    Color32::from_rgb(
                        accent_c.r().saturating_add(18),
                        accent_c.g().saturating_add(18),
                        accent_c.b().saturating_add(18),
                    )
                } else {
                    accent_c
                };
                if play_all_active {
                    painter.circle_stroke(
                        play_all_c,
                        play_all_d * 0.5 + 2.0,
                        Stroke::new(
                            1.5_f32,
                            Color32::from_rgba_unmultiplied(accent_c.r(), accent_c.g(), accent_c.b(), 140),
                        ),
                    );
                }
                painter.circle_filled(play_all_c, play_all_d * 0.5, pa_fill);
                painter.text(
                    Pos2::new(play_all_c.x - 4.5, play_all_c.y),
                    Align2::CENTER_CENTER,
                    icon::PLAY,
                    FontId::proportional(15.0),
                    accent_fg,
                );
                painter.text(
                    Pos2::new(play_all_c.x + 4.5, play_all_c.y),
                    Align2::CENTER_CENTER,
                    icon::PLAY,
                    FontId::proportional(15.0),
                    accent_fg,
                );
                if play_all_resp.clicked() {
                    self.start_play(false);
                }
                cx += play_all_d + 8.0;

                // Smaller Play Current Track circular button
                let sub_d = 36.0_f32;
                let play_tr_c = Pos2::new(cx + sub_d * 0.5, cy);
                let play_tr_rect = Rect::from_center_size(play_tr_c, Vec2::splat(sub_d));
                let play_tr_resp = ui
                    .interact(play_tr_rect, ui.make_persistent_id("modern_tb_play_track"), Sense::click())
                    .on_hover_text("Play Current Track (F5)");
                let pt_fill = if play_track_active {
                    accent_c
                } else if play_tr_resp.hovered() {
                    Color32::from_rgb(
                        surface.r().saturating_add(18),
                        surface.g().saturating_add(18),
                        surface.b().saturating_add(18),
                    )
                } else {
                    surface
                };
                painter.circle_filled(play_tr_c, sub_d * 0.5, pt_fill);
                if play_track_active {
                    painter.circle_stroke(
                        play_tr_c,
                        sub_d * 0.5 + 1.5,
                        Stroke::new(
                            1.2_f32,
                            Color32::from_rgba_unmultiplied(accent_c.r(), accent_c.g(), accent_c.b(), 140),
                        ),
                    );
                }
                painter.text(
                    Pos2::new(play_tr_c.x + 1.0, play_tr_c.y),
                    Align2::CENTER_CENTER,
                    icon::PLAY,
                    FontId::proportional(15.0),
                    if play_track_active { accent_fg } else { icon_fg },
                );
                if play_tr_resp.clicked() {
                    self.start_play(true);
                }
                cx += sub_d + 8.0;

                // Stop circular button (lights up red during playback)
                let red_stop = Color32::from_rgb(0xEF, 0x44, 0x44);
                let stop_c = Pos2::new(cx + sub_d * 0.5, cy);
                let stop_rect = Rect::from_center_size(stop_c, Vec2::splat(sub_d));
                let stop_sense = if playback.is_playing {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let stop_resp = ui
                    .interact(stop_rect, ui.make_persistent_id("modern_tb_stop"), stop_sense)
                    .on_hover_text("Stop Playback (F8)");
                let stop_fill = if playback.is_playing {
                    if stop_resp.hovered() {
                        Color32::from_rgb(0xF8, 0x71, 0x71)
                    } else {
                        red_stop
                    }
                } else {
                    surface
                };
                painter.circle_filled(stop_c, sub_d * 0.5, stop_fill);
                painter.text(
                    stop_c,
                    Align2::CENTER_CENTER,
                    icon::STOP,
                    FontId::proportional(15.0),
                    if playback.is_playing { Color32::WHITE } else { disabled_fg },
                );
                if stop_resp.clicked() {
                    self.stop_playback_now(true);
                }
                cx += sub_d + 10.0;

                // Two-tier Repeat / Return toggles
                let stack_w = 84.0_f32;
                let pill_h = 22.0_f32;
                let rep_rect = Rect::from_min_size(
                    Pos2::new(cx, cy - pill_h - 2.0),
                    Vec2::new(stack_w, pill_h),
                );
                if modern_tb_pill_toggle(
                    ui,
                    rep_rect,
                    "modern_tb_repeat",
                    icon::ARROWS_COUNTER_CLOCKWISE,
                    "Repeat",
                    play_repeats,
                    surface,
                    accent_c,
                    text_fg,
                    disabled_fg,
                    if play_repeats {
                        "Playing repeats (click to ignore)"
                    } else {
                        "Ignoring repeats (click to play)"
                    },
                )
                .clicked()
                {
                    let ed = self.current_editor_mut();
                    ed.ignore_repeats_on_playback = !ed.ignore_repeats_on_playback;
                }

                let ret_rect = Rect::from_min_size(
                    Pos2::new(cx, cy + 2.0),
                    Vec2::new(stack_w, pill_h),
                );
                if modern_tb_pill_toggle(
                    ui,
                    ret_rect,
                    "modern_tb_return",
                    icon::SKIP_BACK,
                    "Return",
                    rewind_on,
                    surface,
                    accent_c,
                    text_fg,
                    disabled_fg,
                    if rewind_on {
                        "Rewind on Stop: On (F9 to toggle)"
                    } else {
                        "Rewind on Stop: Off (F9 to toggle)"
                    },
                )
                .clicked()
                {
                    self.options.rewind_on_stop = !self.options.rewind_on_stop;
                    self.options.save();
                }

                // --- Right Group (Timing Pill + Metronome) ---
                let pill_rect = Rect::from_center_size(
                    Pos2::new(right_x + right_pill_w * 0.5, cy),
                    Vec2::new(right_pill_w, 44.0),
                );
                let pill_bg = Color32::from_rgb(
                    bg_chrome.r().saturating_sub(14),
                    bg_chrome.g().saturating_sub(14),
                    bg_chrome.b().saturating_sub(14),
                );
                painter.rect_filled(pill_rect, CornerRadius::same(8), pill_bg);
                painter.rect_stroke(
                    pill_rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0_f32, border_c),
                    StrokeKind::Inside,
                );

                let div_x = pill_rect.left() + time_zone_w;
                painter.line_segment(
                    [
                        Pos2::new(div_x, pill_rect.top() + 8.0),
                        Pos2::new(div_x, pill_rect.bottom() - 8.0),
                    ],
                    Stroke::new(1.0_f32, border_c),
                );

                // Bar & Time (clickable -> Time at Cursor)
                let time_zone = Rect::from_min_max(pill_rect.left_top(), Pos2::new(div_x, pill_rect.bottom()));
                let time_resp = ui
                    .interact(time_zone, ui.make_persistent_id("modern_tb_time"), Sense::click())
                    .on_hover_text("Time at Cursor / Song Duration (click for details, Ctrl+#)");
                let time_str = format!(
                    "Bar {}  {} / {}",
                    disp_bar,
                    fmt_mmss(cur_time_ms),
                    fmt_mmss(dur_time_ms),
                );
                painter.text(
                    time_zone.center(),
                    Align2::CENTER_CENTER,
                    time_str,
                    FontId::monospace(11.0),
                    if time_resp.hovered() { accent_c } else { text_fg },
                );
                if time_resp.clicked() {
                    self.dialog = ActiveDialog::TimeAtCursor;
                }

                // BPM number (top half -> opens Tempo dialog)
                let bpm_top = Rect::from_min_max(
                    Pos2::new(div_x + 2.0, pill_rect.top() + 2.0),
                    Pos2::new(pill_rect.right() - 2.0, pill_rect.center().y + 1.0),
                );
                let bpm_resp = ui
                    .interact(bpm_top, ui.make_persistent_id("modern_tb_bpm_val"), Sense::click())
                    .on_hover_text(format!(
                        "{} Tempo: {} BPM\nClick to open Tempo & Tap Tempo...",
                        if show_initial { "Song" } else { "Current" },
                        fmt_bpm_display(disp_bpm_f64),
                    ));
                let bpm_text = format!("{} BPM", fmt_bpm_display(disp_bpm_f64));
                painter.text(
                    Pos2::new(bpm_top.center().x, bpm_top.center().y + 1.0),
                    Align2::CENTER_CENTER,
                    bpm_text,
                    FontId::monospace(12.0),
                    if bpm_resp.hovered() { accent_c } else { text_fg },
                );
                if bpm_resp.clicked() {
                    let at_song_start = self.current_editor().cursor.space_idx == 0;
                    self.dialog = ActiveDialog::Tempo {
                        bpm: disp_bpm_u16,
                        apply_initial: show_initial || at_song_start,
                        last_tap: None,
                        tap_intervals: Vec::new(),
                    };
                }

                // Cur / Song toggle (bottom half -> toggles toolbar_show_initial_tempo)
                let bpm_bot = Rect::from_min_max(
                    Pos2::new(div_x + 2.0, pill_rect.center().y + 1.0),
                    Pos2::new(pill_rect.right() - 2.0, pill_rect.bottom() - 2.0),
                );
                let mode_resp = ui
                    .interact(bpm_bot, ui.make_persistent_id("modern_tb_bpm_mode"), Sense::click())
                    .on_hover_text("Click to switch between Current and Song tempo");
                let mode_col = if mode_resp.hovered() { text_fg } else { disabled_fg };
                let mode_lbl = if show_initial { "Song" } else { "Cur" };
                painter.text(
                    Pos2::new(bpm_bot.center().x - 7.0, bpm_bot.center().y - 1.0),
                    Align2::CENTER_CENTER,
                    mode_lbl,
                    FontId::proportional(10.5),
                    mode_col,
                );
                paint_swap_arrows(
                    &painter,
                    Pos2::new(bpm_bot.center().x + 16.0, bpm_bot.center().y - 1.0),
                    mode_col,
                );
                if mode_resp.clicked() {
                    self.toolbar_show_initial_tempo = !self.toolbar_show_initial_tempo;
                }

                // Metronome toggle
                let metro_rect = Rect::from_center_size(
                    Pos2::new(right_x + right_pill_w + 8.0 + 18.0, cy),
                    Vec2::splat(36.0),
                );
                let metro_resp = ui
                    .interact(metro_rect, ui.make_persistent_id("modern_tb_metro"), Sense::click())
                    .on_hover_text(if metro_on {
                        "Metronome: On (F11 to toggle)"
                    } else {
                        "Metronome: Off (F11 to toggle)"
                    });
                let metro_fill = if metro_on {
                    accent_c
                } else if metro_resp.hovered() {
                    surface
                } else {
                    Color32::TRANSPARENT
                };
                if metro_fill != Color32::TRANSPARENT {
                    painter.rect_filled(metro_rect, CornerRadius::same(8), metro_fill);
                }
                painter.text(
                    metro_rect.center(),
                    Align2::CENTER_CENTER,
                    icon::METRONOME,
                    FontId::proportional(18.0),
                    if metro_on { accent_fg } else { icon_fg },
                );
                if metro_resp.clicked() {
                    self.toggle_metronome();
                }

                // Options cog button (far right edge, hover-fade label like left actions)
                let opts_rect = Rect::from_min_size(
                    Pos2::new(right_x + right_pill_w + 8.0 + 36.0 + opts_gap, row_rect.top()),
                    Vec2::new(opts_btn_w, bar_h),
                );
                let opts_hovered = ctx
                    .pointer_hover_pos()
                    .is_some_and(|p| opts_rect.contains(p));
                let opts_label_t = ctx.animate_bool_with_time(
                    ui.make_persistent_id("modern_tb_opts_label"),
                    opts_hovered,
                    0.16,
                );
                if modern_tb_icon_btn(
                    ui,
                    opts_rect,
                    "options",
                    "Options",
                    opts_label_t,
                    true,
                    surface,
                    text_fg,
                    disabled_fg,
                    if cfg!(target_os = "macos") {
                        "Options... (Cmd+,)"
                    } else {
                        "Options... (Ctrl+,)"
                    },
                    |p, c, _| {
                        p.text(
                            c,
                            Align2::CENTER_CENTER,
                            icon::GEAR,
                            FontId::proportional(18.0),
                            icon_fg,
                        );
                    },
                )
                .clicked()
                {
                    self.dialog = ActiveDialog::Options {
                        tab: OptionsTab::General,
                        draft: self.options.clone(),
                        new_theme_name: String::new(),
                    };
                }
            });
    }
}

fn fmt_bpm_display(bpm: f64) -> String {
    let rounded = bpm.round();
    if (bpm - rounded).abs() < 0.005 {
        format!("{:.0}", rounded)
    } else {
        let s = format!("{bpm:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn modern_tb_icon_btn(
    ui: &mut egui::Ui,
    rect: Rect,
    id_key: &str,
    label: &str,
    label_t: f32,
    enabled: bool,
    surface: Color32,
    text_fg: Color32,
    disabled_fg: Color32,
    tooltip: &str,
    paint_glyph: impl FnOnce(&egui::Painter, Pos2, bool),
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui
        .interact(rect, ui.make_persistent_id(("modern_tb_btn", id_key)), sense)
        .on_hover_text(tooltip);
    if enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
        let fill_rect = rect.shrink2(Vec2::new(0.0, 4.0));
        ui.painter()
            .rect_filled(fill_rect, CornerRadius::same(6), surface);
    }
    let icon_center = Pos2::new(rect.center().x, rect.center().y - 5.5 * label_t);
    paint_glyph(ui.painter(), icon_center, enabled);
    if label_t > 0.02 {
        let base_c = if enabled { text_fg } else { disabled_fg };
        let col = Color32::from_rgba_unmultiplied(
            base_c.r(),
            base_c.g(),
            base_c.b(),
            (label_t * 225.0).clamp(0.0, 255.0) as u8,
        );
        ui.painter().text(
            Pos2::new(rect.center().x, rect.bottom() - 8.5),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(9.5),
            col,
        );
    }
    resp
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn modern_tb_pill_toggle(
    ui: &mut egui::Ui,
    rect: Rect,
    id_key: &str,
    glyph: &str,
    label: &str,
    active: bool,
    surface: Color32,
    accent_c: Color32,
    text_fg: Color32,
    disabled_fg: Color32,
    tooltip: &str,
) -> egui::Response {
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_key), Sense::click())
        .on_hover_text(tooltip);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), surface);
    }
    let glyph_fg = if active { accent_c } else { disabled_fg };
    let label_fg = if active { text_fg } else { disabled_fg };
    ui.painter().text(
        Pos2::new(rect.left() + 14.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(13.0),
        glyph_fg,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.0),
        label_fg,
    );
    resp
}

#[cfg(not(target_os = "macos"))]
fn paint_swap_arrows(painter: &egui::Painter, center: Pos2, color: Color32) {
    let s = Stroke::new(1.0_f32, color);
    let y_top = center.y - 2.0;
    let y_bot = center.y + 2.0;
    let x0 = center.x - 4.0;
    let x1 = center.x + 4.0;
    painter.line_segment([Pos2::new(x0, y_top), Pos2::new(x1, y_top)], s);
    painter.line_segment([Pos2::new(x1 - 2.2, y_top - 1.8), Pos2::new(x1, y_top)], s);
    painter.line_segment([Pos2::new(x1, y_bot), Pos2::new(x0, y_bot)], s);
    painter.line_segment([Pos2::new(x0 + 2.2, y_bot + 1.8), Pos2::new(x0, y_bot)], s);
}

#[allow(clippy::too_many_arguments)]
#[cfg(not(target_os = "macos"))]
fn toolbar_icon_btn(
    ui: &mut egui::Ui,
    size: Vec2,
    label: Option<&str>,
    enabled: bool,
    active: bool,
    surface: Color32,
    active_fill: Color32,
    active_stroke: Color32,
    label_color: Color32,
    tooltip: &str,
    paint_glyph: impl FnOnce(&egui::Painter, Rect, bool),
) -> egui::Response {
    let actual_size = if let Some(lbl) = label {
        let lw = ui
            .painter()
            .layout_no_wrap(lbl.to_string(), FontId::proportional(9.5), label_color)
            .size()
            .x;
        Vec2::new(size.x.max((lw + 14.0).max(46.0)), size.y.max(38.0))
    } else {
        size
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(actual_size, sense);
    let fill = if !enabled {
        Color32::from_rgba_unmultiplied(surface.r(), surface.g(), surface.b(), 140)
    } else if active {
        active_fill
    } else if resp.is_pointer_button_down_on() {
        active_fill
    } else if resp.hovered() {
        Color32::from_rgb(
            surface.r().saturating_add(18),
            surface.g().saturating_add(18),
            surface.b().saturating_add(18),
        )
    } else {
        surface
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    if active && enabled {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0_f32, active_stroke),
            StrokeKind::Inside,
        );
    }
    if let Some(lbl) = label {
        let icon_rect = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + 2.0),
            Pos2::new(rect.right(), rect.bottom() - 14.0),
        );
        paint_glyph(ui.painter(), icon_rect, enabled);
        ui.painter().text(
            Pos2::new(rect.center().x, rect.bottom() - 7.5),
            Align2::CENTER_CENTER,
            lbl,
            FontId::proportional(9.5),
            label_color,
        );
    } else {
        paint_glyph(ui.painter(), rect, enabled);
    }
    resp.on_hover_text(tooltip)
}

/// Control bar sizes (points).
#[cfg(target_os = "macos")]
const MAC_BAR_ICON: f32 = 17.5;
#[cfg(target_os = "macos")]
const MAC_BAR_LABEL: f32 = 11.0;
#[cfg(target_os = "macos")]
const MAC_BAR_LABELED_H: f32 = 44.0;
#[cfg(target_os = "macos")]
const MAC_BAR_LABELS_MIN_W: f32 = 1110.0;
/// Left edge of the first label, matching the in-window menu strip.
#[cfg(target_os = "macos")]
const MAC_BAR_TEXT_X: f32 = 16.0;
/// How far the rounded button groups extend past their buttons.
#[cfg(target_os = "macos")]
const MAC_CAPSULE_PAD: f32 = 3.0;

/// macOS: Logic Pro control-bar button (borderless, soft hover, lit when on).
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn toolbar_icon_btn(
    ui: &mut egui::Ui,
    size: Vec2,
    label: Option<&str>,
    enabled: bool,
    active: bool,
    surface: Color32,
    active_fill: Color32,
    active_stroke: Color32,
    label_color: Color32,
    tooltip: &str,
    paint_glyph: impl FnOnce(&egui::Painter, Rect, bool),
) -> egui::Response {
    let actual_size = if let Some(lbl) = label {
        let lw = ui
            .painter()
            .layout_no_wrap(lbl.to_string(), FontId::proportional(MAC_BAR_LABEL), label_color)
            .size()
            .x;
        Vec2::new(size.x.max(lw + 16.0), size.y)
    } else {
        size
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(actual_size, sense);
    // Logic Pro control-bar buttons: borderless glyphs that gain a soft rounded
    // backing on hover, and a solid lit fill when a mode is switched on.
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if active {
        active_fill
    } else if resp.is_pointer_button_down_on() {
        dialogs::shade(surface, 14)
    } else if resp.hovered() {
        surface
    } else {
        Color32::TRANSPARENT
    };
    let _ = active_stroke;
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    if let Some(lbl) = label {
        let icon_rect = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + 2.0),
            Pos2::new(rect.right(), rect.bottom() - 16.0),
        );
        paint_glyph(ui.painter(), icon_rect, enabled);
        ui.painter().text(
            Pos2::new(rect.center().x, rect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            lbl,
            FontId::proportional(MAC_BAR_LABEL),
            label_color,
        );
    } else {
        paint_glyph(ui.painter(), rect, enabled);
    }
    resp.on_hover_text(tooltip)
}

fn paint_duotone_icon(
    painter: &egui::Painter,
    center: Pos2,
    glyph: &str,
    size: f32,
    tint: Color32,
    is_folder: bool,
) {
    let fill_color = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 64);
    // macOS draws these icons larger, so the tinted backing scales with them.
    let k = if cfg!(target_os = "macos") { size / 15.0 } else { 1.0 };
    let fill_rect = if is_folder {
        Rect::from_center_size(Pos2::new(center.x, center.y + 1.5 * k), Vec2::new(10.5, 7.0) * k)
    } else {
        Rect::from_center_size(center, Vec2::new(9.5, 9.5) * k)
    };
    painter.rect_filled(fill_rect, CornerRadius::same(2), fill_color);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(size),
        tint,
    );
}

fn icon_menu_text(
    glyph: &str,
    label: &str,
    icon_color: Color32,
    text_color: Color32,
    size: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        glyph,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(size + 1.0),
            color: icon_color,
            ..Default::default()
        },
    );
    if !label.is_empty() {
        job.append(
            &format!(" {label}"),
            0.0,
            egui::TextFormat {
                font_id: FontId::proportional(size),
                color: text_color,
                ..Default::default()
            },
        );
    }
    job
}

fn load_logo_texture(ctx: &Context) -> Option<egui::TextureHandle> {
    #[cfg(has_embedded_logo)]
    {
        // macOS: the dark app icon, shown in Settings ▸ About.
        #[cfg(target_os = "macos")]
        let embedded = include_bytes!("../../macos/icon/about.png");
        #[cfg(not(target_os = "macos"))]
        let embedded = include_bytes!("../../assets/logo.png");
        if let Ok(img) = image::load_from_memory(embedded) {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            return Some(ctx.load_texture("rabit_logo", color_img, egui::TextureOptions::LINEAR));
        }
    }

    let mut candidates = vec![PathBuf::from("assets/logo.png")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets").join("logo.png"));
            if let Some(p2) = dir.parent().and_then(|d| d.parent()) {
                candidates.push(p2.join("assets").join("logo.png"));
            }
        }
    }
    for p in candidates {
        if p.exists() {
            if let Ok(img) = image::open(&p) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                return Some(ctx.load_texture("rabit_logo", color_img, egui::TextureOptions::LINEAR));
            }
        }
    }
    None
}

/// Lazily decoded APNG animation for the About logo (`assets/logo_anim.png`).
/// Plays once when hovered and re-arms only after the pointer leaves the logo.
pub struct LogoAnim {
    frames: Vec<(egui::TextureHandle, Duration)>,
    total_duration: Duration,
    load_attempted: bool,
    playing: bool,
    started_at: Option<Instant>,
    armed: bool,
}

impl Default for LogoAnim {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            total_duration: Duration::ZERO,
            load_attempted: false,
            playing: false,
            started_at: None,
            armed: true,
        }
    }
}

impl LogoAnim {
    pub fn ensure_loaded(&mut self, ctx: &Context) {
        if self.load_attempted {
            return;
        }
        self.load_attempted = true;

        #[cfg(has_embedded_logo_anim)]
        {
            let embedded = include_bytes!("../../assets/logo_anim.png");
            if self.decode_apng_bytes(ctx, embedded) {
                return;
            }
        }

        let mut candidates = vec![PathBuf::from("assets/logo_anim.png")];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("assets").join("logo_anim.png"));
                if let Some(p2) = dir.parent().and_then(|d| d.parent()) {
                    candidates.push(p2.join("assets").join("logo_anim.png"));
                }
            }
        }
        for p in candidates {
            if p.exists() {
                if let Ok(bytes) = std::fs::read(&p) {
                    if self.decode_apng_bytes(ctx, &bytes) {
                        return;
                    }
                }
            }
        }
    }

    fn decode_apng_bytes(&mut self, ctx: &Context, bytes: &[u8]) -> bool {
        use image::codecs::png::PngDecoder;
        use image::AnimationDecoder;

        let Ok(decoder) = PngDecoder::new(std::io::Cursor::new(bytes)) else {
            return false;
        };
        if !decoder.is_apng().unwrap_or(false) {
            return false;
        }
        let Ok(apng) = decoder.apng() else {
            return false;
        };

        let mut decoded = Vec::new();
        let mut total = Duration::ZERO;
        for (idx, frame_res) in apng.into_frames().enumerate() {
            let Ok(frame) = frame_res else {
                break;
            };
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = if den == 0 || num == 0 {
                33.0
            } else {
                (num as f64 / den as f64).max(10.0)
            };
            let dur = Duration::from_secs_f64(ms / 1000.0);
            let buf = frame.into_buffer();
            let size = [buf.width() as usize, buf.height() as usize];
            let color_img = egui::ColorImage::from_rgba_unmultiplied(size, buf.as_raw());
            let tex = ctx.load_texture(
                format!("rabit_logo_anim_{idx}"),
                color_img,
                egui::TextureOptions::LINEAR,
            );
            total += dur;
            decoded.push((tex, dur));
        }

        if decoded.len() >= 2 && total > Duration::ZERO {
            self.frames = decoded;
            self.total_duration = total;
            true
        } else {
            false
        }
    }

    /// Updates hover playback state and returns the current frame texture while
    /// animating, or `None` when idle (caller should render the static `logo_tex`).
    pub fn update_and_texture(
        &mut self,
        ctx: &Context,
        hovered: bool,
    ) -> Option<&egui::TextureHandle> {
        if self.frames.is_empty() {
            return None;
        }

        if !hovered {
            self.armed = true;
        } else if self.armed && !self.playing {
            self.playing = true;
            self.armed = false;
            self.started_at = Some(Instant::now());
        }

        if !self.playing {
            return None;
        }

        let elapsed = self
            .started_at
            .map_or(Duration::ZERO, |t| t.elapsed());
        if elapsed >= self.total_duration {
            self.playing = false;
            self.started_at = None;
            return None;
        }

        let mut acc = Duration::ZERO;
        for (tex, dur) in &self.frames {
            acc += *dur;
            if elapsed < acc {
                let remaining = acc.saturating_sub(elapsed);
                ctx.request_repaint_after(remaining);
                return Some(tex);
            }
        }

        self.playing = false;
        self.started_at = None;
        None
    }
}

fn default_export_name(doc: &TabDocument, ext: &str) -> String {
    let stem = if let Some(p) = &doc.editor.file_path {
        p.file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "song".to_string())
    } else if !doc.editor.song.metadata.title.trim().is_empty() {
        doc.editor.song.metadata.title.trim().to_string()
    } else if let Some(fallback) = &doc.title_fallback {
        fallback
            .strip_suffix(".tbt")
            .or_else(|| fallback.strip_suffix(".TBT"))
            .unwrap_or(fallback)
            .to_string()
    } else {
        "untitled".to_string()
    };
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim();
    if trimmed.is_empty() {
        format!("song.{ext}")
    } else {
        format!("{trimmed}.{ext}")
    }
}

fn default_midi_export_name(doc: &TabDocument) -> String {
    default_export_name(doc, "mid")
}

fn default_musicxml_export_name(doc: &TabDocument) -> String {
    default_export_name(doc, "musicxml")
}

fn fmt_mmss(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

/// macOS: SF Pro / SF Mono system fonts (read from the OS, never bundled).
#[cfg(target_os = "macos")]
fn register_mac_fonts(fonts: &mut egui::FontDefinitions) {
    // Use the macOS system faces (SF Pro / SF Mono), as Logic Pro does. They are read
    // from the OS at runtime, never bundled. Apple Symbols covers ⌘ ⇧ ⌥ ⌫ glyphs.
    let font_dir = Path::new("/System/Library/Fonts");
    let load = |file: &str| std::fs::read(font_dir.join(file)).ok();
    let mut add = |name: &str, bytes: Vec<u8>, family: egui::FontFamily, front: bool| {
        fonts
            .font_data
            .insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        let list = fonts.families.entry(family).or_default();
        if front {
            list.insert(0, name.to_string());
        } else {
            list.push(name.to_string());
        }
    };
    if let Some(bytes) = load("SFNS.ttf") {
        add("sf_pro", bytes, egui::FontFamily::Proportional, true);
    }
    if let Some(bytes) = load("SFNSMono.ttf") {
        add("sf_mono", bytes, egui::FontFamily::Monospace, true);
    }
    if let Some(bytes) = load("Apple Symbols.ttf") {
        add("apple_symbols", bytes.clone(), egui::FontFamily::Proportional, false);
        add("apple_symbols_mono", bytes, egui::FontFamily::Monospace, false);
    }
}

/// Height of the transparent macOS title bar strip that hosts the traffic lights.
#[cfg(target_os = "macos")]
const MAC_TITLE_BAR_H: f32 = 28.0;

#[cfg(target_os = "macos")]
fn render_mac_title_bar(ctx: &Context, title: &str, bg: Color32, fg: Color32) {
    egui::TopBottomPanel::top("rabit_title_bar")
        .exact_height(MAC_TITLE_BAR_H)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(bg).inner_margin(egui::Margin::ZERO))
        .show(ctx, |ui| {
            let r = ui.max_rect();
            let resp = ui.interact(r, ui.id().with("mac_titlebar_drag"), Sense::click_and_drag());
            if resp.double_clicked() {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            } else if resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            // Leave room for the traffic lights on the left.
            let clip = Rect::from_min_max(Pos2::new(r.left() + 80.0, r.top()), Pos2::new(r.right() - 12.0, r.bottom()));
            ui.painter().with_clip_rect(clip).text(
                r.center(),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(13.0),
                fg,
            );
        });
}

/// Converts a Windows-style shortcut hint ("Ctrl+Shift+S") to the platform's notation.
pub fn sc(s: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        let special = match s {
            "Ctrl+Y" => Some("⇧⌘Z"),
            "Ctrl+#" => Some("⌘I"),
            "F5" => Some("↩ or F5"),
            "F6" => Some("⌘↩ or F6"),
            "F8" => Some("↩, ⌘. or F8"),
            _ => None,
        };
        if let Some(m) = special {
            return m.to_string();
        }
        s.replace("Ctrl+Shift+", "⇧⌘")
            .replace("Ctrl+MouseWheel", "⌘-scroll or pinch")
            .replace("Ctrl+", "⌘")
            .replace("Shift+", "⇧")
            .replace("Alt+", "⌥")
            .replace("BkSp", "⌫")
            .replace("Backspace", "⌫")
            .replace("⌘Up", "⌘↑")
            .replace("⌘Down", "⌘↓")
    }
    #[cfg(not(target_os = "macos"))]
    {
        s.to_string()
    }
}

/// A fresh press of Return or Enter. Repeats are ignored so that holding the key to
/// confirm a dialog doesn't also start playback.
#[cfg(target_os = "macos")]
fn return_pressed(events: &[Event]) -> bool {
    events.iter().any(|ev| {
        matches!(ev, Event::Key { key: Key::Enter, pressed: true, repeat: false, .. })
    })
}

/// Logic-style LCD: recessed display showing the bar and tempo.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn lcd_display(
    ui: &mut egui::Ui,
    bar: usize,
    bpm: &str,
    showing_initial: bool,
    tooltip: &str,
    height: f32,
    fill: Color32,
    stroke: Color32,
    text: Color32,
    muted: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(176.0, height), Sense::click());
    // Same height as the button groups on either side.
    let h = height + MAC_CAPSULE_PAD * 2.0;
    let border = if resp.hovered() { dialogs::shade(stroke, 40) } else { stroke };
    let p = ui.painter();
    let lcd = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), h));
    p.rect_filled(lcd, CornerRadius::same(7), dialogs::shade(fill, -6));
    p.rect_stroke(lcd, CornerRadius::same(7), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    let split = lcd.left() + lcd.width() * 0.42;
    p.vline(split, (lcd.top() + 6.0)..=(lcd.bottom() - 6.0), Stroke::new(1.0_f32, stroke));
    // Smaller type when the bar is icon-only, so the numbers clear their captions.
    let compact = height < MAC_BAR_LABELED_H;
    let (num_size, cap_size, num_pos, cap_inset) =
        if compact { (15.5, 8.5, 0.36, 8.5) } else { (18.5, 10.0, 0.40, 11.0) };
    let num_y = lcd.top() + h * num_pos;
    let cap_y = lcd.bottom() - cap_inset;
    let num_font = FontId::proportional(num_size);
    let cap_font = FontId::proportional(cap_size);
    let bar_x = (lcd.left() + split) * 0.5;
    let tempo_x = (split + lcd.right()) * 0.5;
    p.text(Pos2::new(bar_x, num_y), Align2::CENTER_CENTER, bar.to_string(), num_font.clone(), text);
    p.text(Pos2::new(bar_x, cap_y), Align2::CENTER_CENTER, "BAR", cap_font.clone(), muted);
    p.text(Pos2::new(tempo_x, num_y), Align2::CENTER_CENTER, bpm, num_font, text);
    p.text(
        Pos2::new(tempo_x, cap_y),
        Align2::CENTER_CENTER,
        if showing_initial { "START TEMPO" } else { "TEMPO" },
        cap_font,
        muted,
    );
    resp.on_hover_text(tooltip)
}
