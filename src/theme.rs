use crate::model::InstrumentKind;
use egui::Color32;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeColors {
    pub background: [u8; 3],
    pub lines: [u8; 3],
    pub bar_lines: [u8; 3],
    pub tuning_text: [u8; 3],
    pub numbers: [u8; 3],
    pub effects: [u8; 3],
    pub track_effects: [u8; 3],
    pub blank_line_text: [u8; 3],
    pub note_highlight: [u8; 3],
    #[serde(default = "default_playback_line_color")]
    pub playback_line: [u8; 3],
    pub chrome_bg: [u8; 3],
    pub chrome_surface: [u8; 3],
    pub chrome_border: [u8; 3],
    pub chrome_text: [u8; 3],
    pub accent: [u8; 3],
}

fn default_playback_line_color() -> [u8; 3] {
    [0x38, 0xD9, 0xC0]
}

impl ThemeColors {
    pub fn c(rgb: [u8; 3]) -> Color32 {
        Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    }

    pub fn ca(rgb: [u8; 3], alpha: u8) -> Color32 {
        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha)
    }

    pub fn luminance(rgb: [u8; 3]) -> f32 {
        (0.2126 * (rgb[0] as f32) + 0.7152 * (rgb[1] as f32) + 0.0722 * (rgb[2] as f32)) / 255.0
    }

    fn srgb_channel_linear(c: u8) -> f32 {
        let v = (c as f32) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
        0.2126 * Self::srgb_channel_linear(rgb[0])
            + 0.7152 * Self::srgb_channel_linear(rgb[1])
            + 0.0722 * Self::srgb_channel_linear(rgb[2])
    }

    pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
        let la = Self::relative_luminance(a);
        let lb = Self::relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        [
            (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round().clamp(0.0, 255.0) as u8,
            (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round().clamp(0.0, 255.0) as u8,
            (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round().clamp(0.0, 255.0) as u8,
        ]
    }

    /// Computes `(box_fill, letter_fg, border_stroke)` for track effect badges.
    /// Keeps high contrast between letter and box, and inverts the box to light/dark
    /// when a user picks a dark-on-dark or light-on-light color combination.
    pub fn track_effect_box_colors(fx: [u8; 3], bg: [u8; 3]) -> (Color32, Color32, Color32) {
        let l_bg = Self::relative_luminance(bg);
        let l_fx = Self::relative_luminance(fx);
        let mut letter = fx;

        if l_bg < 0.28 {
            if l_fx < 0.18 {
                let mut box_rgb = Self::lerp_rgb(fx, [238, 240, 245], 0.84);
                for step in 1..=8 {
                    if Self::contrast_ratio(letter, box_rgb) >= 4.8 {
                        break;
                    }
                    let t = (step as f32) / 8.0;
                    box_rgb = Self::lerp_rgb(box_rgb, [248, 249, 252], t * 0.5);
                    if Self::contrast_ratio(letter, box_rgb) < 4.8 {
                        letter = Self::lerp_rgb(letter, [12, 14, 18], t * 0.35);
                    }
                }
                let border = Self::lerp_rgb(box_rgb, letter, 0.24);
                return (Self::c(box_rgb), Self::c(letter), Self::c(border));
            }

            let mut box_rgb = Self::lerp_rgb(bg, fx, 0.18);
            for step in 1..=10 {
                if Self::contrast_ratio(letter, box_rgb) >= 4.8 {
                    break;
                }
                let t = (step as f32) / 10.0;
                box_rgb = Self::lerp_rgb(box_rgb, [10, 12, 16], t * 0.35);
                letter = Self::lerp_rgb(fx, [245, 247, 252], t * 0.72);
            }
            let border = Self::lerp_rgb(box_rgb, letter, 0.34);
            (Self::c(box_rgb), Self::c(letter), Self::c(border))
        } else {
            if l_fx > 0.48 {
                let mut box_rgb = Self::lerp_rgb(fx, [26, 30, 38], 0.86);
                for step in 1..=8 {
                    if Self::contrast_ratio(letter, box_rgb) >= 4.8 {
                        break;
                    }
                    let t = (step as f32) / 8.0;
                    box_rgb = Self::lerp_rgb(box_rgb, [12, 14, 18], t * 0.5);
                    if Self::contrast_ratio(letter, box_rgb) < 4.8 {
                        letter = Self::lerp_rgb(letter, [252, 253, 255], t * 0.35);
                    }
                }
                let border = Self::lerp_rgb(box_rgb, letter, 0.25);
                return (Self::c(box_rgb), Self::c(letter), Self::c(border));
            }

            let mut box_rgb = Self::lerp_rgb(bg, fx, 0.14);
            for step in 1..=10 {
                if Self::contrast_ratio(letter, box_rgb) >= 4.8 {
                    break;
                }
                let t = (step as f32) / 10.0;
                box_rgb = Self::lerp_rgb(box_rgb, [248, 250, 252], t * 0.35);
                letter = Self::lerp_rgb(fx, [12, 16, 24], t * 0.72);
            }
            let border = Self::lerp_rgb(box_rgb, letter, 0.28);
            (Self::c(box_rgb), Self::c(letter), Self::c(border))
        }
    }

    /// Returns high-contrast foreground color (crisp white or dark ink) for icons/text over `bg`.
    pub fn contrast_fg(bg: [u8; 3]) -> Color32 {
        if Self::luminance(bg) > 0.56 {
            Color32::from_rgb(0x11, 0x18, 0x27)
        } else {
            Color32::from_rgb(0xF1, 0xF5, 0xF9)
        }
    }

    /// Returns secondary foreground color with guaranteed legibility over `bg`.
    pub fn contrast_fg_muted(bg: [u8; 3]) -> Color32 {
        if Self::luminance(bg) > 0.56 {
            Color32::from_rgb(0x33, 0x41, 0x55)
        } else {
            Color32::from_rgb(0xCB, 0xD5, 0xE1)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub built_in: bool,
    pub colors: ThemeColors,
    #[serde(default = "default_font_normal")]
    pub font_normal_size: f32,
    #[serde(default = "default_font_small")]
    pub font_small_size: f32,
    #[serde(default = "default_horizontal_padding")]
    pub horizontal_padding: f32,
    #[serde(default = "default_true")]
    pub draw_track_effect_box: bool,
    #[serde(default = "default_true")]
    pub show_subdivision_lines: bool,
}

fn default_font_normal() -> f32 {
    13.0
}
fn default_font_small() -> f32 {
    10.5
}
fn default_horizontal_padding() -> f32 {
    4.5
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTuningPreset {
    pub name: String,
    pub instrument_kind: InstrumentKind,
    pub offsets: [i8; 8],
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FontSettings {
    pub normal_size: f32,
    pub small_size: f32,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            normal_size: default_font_normal(),
            small_size: default_font_small(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MidiImportTuningMode {
    Standard,
    Smart,
    AlwaysFreeForm,
}

impl Default for MidiImportTuningMode {
    fn default() -> Self {
        Self::Smart
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MidiImportUserTuningMode {
    Off,
    PreferZeroDrop,
    RequireBestFit,
}

impl Default for MidiImportUserTuningMode {
    fn default() -> Self {
        Self::Off
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppOptions {
    #[serde(default = "default_true")]
    pub scroll_bar_at_a_time: bool,
    #[serde(default)]
    pub mouse_wheel_vertical: bool,
    #[serde(default)]
    pub draw_numbers_transparently: bool,
    #[serde(default = "default_true")]
    pub always_keep_tuning_visible: bool,
    #[serde(default)]
    pub hide_cursor_while_playing: bool,
    #[serde(default = "default_true")]
    pub highlight_notes_during_playback: bool,
    #[serde(default = "default_true")]
    pub display_moving_bar_during_playback: bool,
    #[serde(default = "default_true")]
    pub enable_bank_selection: bool,
    #[serde(default = "default_true")]
    pub rewind_on_stop: bool,
    #[serde(default)]
    pub preferred_midi_port: String,
    #[serde(default)]
    pub metronome_enabled: bool,
    #[serde(default = "default_metro_vol")]
    pub metronome_volume: u8,
    #[serde(default = "default_true")]
    pub accent_first_beat: bool,
    #[serde(default = "default_metro_drum")]
    pub metronome_drum: u8,
    #[serde(default = "default_preview_duration_ms")]
    pub preview_note_duration_ms: u16,
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    #[serde(default = "default_theme_name", alias = "active_scheme_name")]
    pub active_theme_name: String,
    #[serde(default)]
    pub fonts: FontSettings,
    #[serde(default)]
    pub recent_files: Vec<String>,
    #[serde(default)]
    pub debug: bool,
    #[serde(default)]
    pub display_toolbar_labels: bool,
    /// macOS: also show the app's menus in a strip under the title bar.
    #[cfg(target_os = "macos")]
    #[serde(default)]
    pub show_window_menus: bool,
    #[serde(default = "default_true")]
    pub modern_toolbar: bool,

    // MIDI Import — General & Timing
    #[serde(default = "default_true")]
    pub midi_import_detect_atrs: bool,
    #[serde(default = "default_true")]
    pub midi_import_smart_rhythm_dp: bool,
    #[serde(default = "default_true")]
    pub midi_import_cluster_strums: bool,
    #[serde(default = "default_true")]
    pub midi_import_sustain_pedal: bool,
    #[serde(default)]
    pub midi_import_tuning_mode: MidiImportTuningMode,
    #[serde(default)]
    pub midi_import_user_tuning_mode: MidiImportUserTuningMode,
    #[serde(default)]
    pub midi_import_try_user_tunings: bool,
    #[serde(default = "default_true")]
    pub midi_import_freeform_8strings: bool,
    #[serde(default = "default_true")]
    pub midi_import_octave_shift: bool,
    #[serde(default = "default_true")]
    pub midi_import_collision_fallback: bool,
    #[serde(default = "default_true")]
    pub midi_import_split_and_consolidate: bool,
    #[serde(default = "default_true")]
    pub midi_import_place_stops: bool,
    #[serde(default)]
    pub midi_import_skip_close_stops: bool,
    #[serde(default = "default_stop_gap")]
    pub midi_import_stop_gap_spaces: u8,
    #[serde(default = "default_true")]
    pub midi_import_soft_velocity: bool,

    // MIDI Import — Guitar & Fingering (automatically bypassed on non-guitar / raw Free-Form tracks)
    #[serde(default = "default_true")]
    pub midi_import_sustain_aware_strings: bool,
    #[serde(default = "default_true")]
    pub midi_import_time_weighted_shifts: bool,
    #[serde(default = "default_true")]
    pub midi_import_ergonomic_stretch: bool,
    #[serde(default = "default_true")]
    pub midi_import_minimize_string_skips: bool,
    #[serde(default = "default_true")]
    pub midi_import_detect_non_ringing: bool,
    #[serde(default)]
    pub midi_import_detect_muted_strings: bool,
    #[serde(default = "default_true")]
    pub midi_import_infer_strums: bool,
    #[serde(default = "default_true")]
    pub midi_import_infer_guitar_articulations: bool,

    #[serde(default)]
    pub seen_extended_format_notice: bool,

    /// Loaded dynamically from `%APPDATA%\rabit\themes\*.json` (never serialized into options.json)
    #[serde(skip)]
    pub themes: Vec<Theme>,
    /// Loaded dynamically from `%APPDATA%\rabit\tuning\*.json` (never serialized into options.json)
    #[serde(skip)]
    pub user_tunings: Vec<UserTuningPreset>,
}

fn default_true() -> bool {
    true
}
fn default_stop_gap() -> u8 {
    1
}
fn default_metro_vol() -> u8 {
    96
}
fn default_metro_drum() -> u8 {
    37
}
fn default_preview_duration_ms() -> u16 {
    320
}
fn default_zoom() -> f32 {
    1.0
}
/// Theme used for new installs and when the saved theme no longer exists.
/// Windows keeps the original "rSynth Dark"; macOS defaults to "Logic Dark".
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_THEME_NAME: &str = "rSynth Dark";
#[cfg(target_os = "macos")]
pub const DEFAULT_THEME_NAME: &str = "Logic Dark";

/// Name of the original dark theme (the macOS build has no rSynth, so it is renamed there).
#[cfg(not(target_os = "macos"))]
const RSYNTH_DARK_THEME_NAME: &str = "rSynth Dark";
#[cfg(target_os = "macos")]
const RSYNTH_DARK_THEME_NAME: &str = "Ocean Dark";

/// Rabit's pink theme, renamed in Downstroke.
#[cfg(not(target_os = "macos"))]
const RABIT_DARK_THEME_NAME: &str = "Rabit Dark";
#[cfg(target_os = "macos")]
const RABIT_DARK_THEME_NAME: &str = "Magenta Dark";

fn default_theme_name() -> String {
    DEFAULT_THEME_NAME.to_string()
}

pub fn builtin_themes() -> Vec<Theme> {
    vec![
        Theme {
            name: RSYNTH_DARK_THEME_NAME.to_string(),
            built_in: true,
            font_normal_size: 13.0,
            font_small_size: 10.5,
            horizontal_padding: 4.5,
            draw_track_effect_box: true,
            show_subdivision_lines: true,
            colors: ThemeColors {
                background: [0x08, 0x1A, 0x24],
                lines: [0x26, 0x52, 0x6B],
                bar_lines: [0x4E, 0x86, 0xA8],
                tuning_text: [0x8C, 0xC4, 0xE2],
                numbers: [0xD2, 0xF0, 0xFF],
                effects: [0x4E, 0xB8, 0xFF],
                track_effects: [0x38, 0xD9, 0xC0],
                blank_line_text: [0x93, 0xC5, 0xFD],
                note_highlight: [0x1B, 0x49, 0x65],
                playback_line: [0x38, 0xD9, 0xC0],
                chrome_bg: [0x1E, 0x22, 0x28],
                chrome_surface: [0x27, 0x2D, 0x35],
                chrome_border: [0x35, 0x3D, 0x47],
                chrome_text: [0xE2, 0xE8, 0xF0],
                accent: [0x2D, 0x7D, 0xD2],
            },
        },
        Theme {
            name: "Midnight Studio".to_string(),
            built_in: true,
            font_normal_size: 13.0,
            font_small_size: 10.5,
            horizontal_padding: 4.5,
            draw_track_effect_box: true,
            show_subdivision_lines: true,
            colors: ThemeColors {
                background: [0x0F, 0x13, 0x1A],
                lines: [0x2A, 0x36, 0x4A],
                bar_lines: [0x58, 0x6E, 0x91],
                tuning_text: [0x94, 0xA3, 0xB8],
                numbers: [0xF1, 0xF5, 0xF9],
                effects: [0x60, 0xA5, 0xFA],
                track_effects: [0x2D, 0xD4, 0xBF],
                blank_line_text: [0xCB, 0xD5, 0xE1],
                note_highlight: [0x1E, 0x3A, 0x5F],
                playback_line: [0x2D, 0xD4, 0xBF],
                chrome_bg: [0x16, 0x19, 0x20],
                chrome_surface: [0x1F, 0x24, 0x2D],
                chrome_border: [0x2F, 0x36, 0x44],
                chrome_text: [0xF1, 0xF5, 0xF9],
                accent: [0x3B, 0x82, 0xF6],
            },
        },
        Theme {
            name: "Classic TabIt Light".to_string(),
            built_in: true,
            font_normal_size: 13.0,
            font_small_size: 10.5,
            horizontal_padding: 4.5,
            draw_track_effect_box: true,
            show_subdivision_lines: true,
            colors: ThemeColors {
                background: [0xFF, 0xFF, 0xFF],
                lines: [0xB8, 0xBF, 0xC9],
                bar_lines: [0x11, 0x18, 0x27],
                tuning_text: [0x11, 0x18, 0x27],
                numbers: [0x00, 0x00, 0x00],
                effects: [0x00, 0x00, 0xFF],
                track_effects: [0x00, 0x80, 0x80],
                blank_line_text: [0x00, 0x00, 0x80],
                note_highlight: [0xC0, 0xC0, 0xC0],
                playback_line: [0x00, 0x80, 0x80],
                chrome_bg: [0xF0, 0xF0, 0xF0],
                chrome_surface: [0xE5, 0xE7, 0xEB],
                chrome_border: [0xCB, 0xD5, 0xE1],
                chrome_text: [0x11, 0x18, 0x27],
                accent: [0x25, 0x63, 0xEB],
            },
        },
        Theme {
            name: RABIT_DARK_THEME_NAME.to_string(),
            built_in: true,
            font_normal_size: 13.0,
            font_small_size: 10.5,
            horizontal_padding: 4.5,
            draw_track_effect_box: true,
            show_subdivision_lines: true,
            colors: ThemeColors {
                background: [0x14, 0x13, 0x18],
                lines: [0x34, 0x2B, 0x38],
                bar_lines: [0x6E, 0x5A, 0x76],
                tuning_text: [0xB8, 0xA8, 0xC4],
                numbers: [0xF4, 0xEF, 0xF7],
                effects: [0xF4, 0x72, 0xD0],
                track_effects: [0xEC, 0x48, 0x99],
                blank_line_text: [0xF9, 0xA8, 0xE8],
                note_highlight: [0x4A, 0x21, 0x48],
                playback_line: [0xEC, 0x48, 0x99],
                chrome_bg: [0x1B, 0x1A, 0x20],
                chrome_surface: [0x24, 0x22, 0x2B],
                chrome_border: [0x3B, 0x35, 0x45],
                chrome_text: [0xF2, 0xEE, 0xF5],
                accent: [0xE0, 0x28, 0xC0],
            },
        },
        // Logic Pro-style neutral dark theme (the default on macOS).
        Theme {
            name: "Logic Dark".to_string(),
            built_in: true,
            font_normal_size: 13.0,
            font_small_size: 10.5,
            horizontal_padding: 4.5,
            draw_track_effect_box: true,
            show_subdivision_lines: true,
            colors: ThemeColors {
                background: [0x1E, 0x1E, 0x20],
                lines: [0x3A, 0x3A, 0x3E],
                bar_lines: [0x6C, 0x6C, 0x72],
                tuning_text: [0x9A, 0x9A, 0xA0],
                numbers: [0xEC, 0xEC, 0xEE],
                effects: [0xF2, 0xC1, 0x4E],
                track_effects: [0x5E, 0xD0, 0x8C],
                blank_line_text: [0xB8, 0xB8, 0xBE],
                note_highlight: [0x2C, 0x4A, 0x6E],
                playback_line: [0x38, 0xD9, 0xC0],
                chrome_bg: [0x2B, 0x2B, 0x2E],
                chrome_surface: [0x3D, 0x3D, 0x41],
                chrome_border: [0x14, 0x14, 0x16],
                chrome_text: [0xDE, 0xDE, 0xE2],
                accent: [0x3A, 0x8D, 0xF5],
            },
        },
    ]
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            scroll_bar_at_a_time: true,
            mouse_wheel_vertical: false,
            draw_numbers_transparently: false,
            always_keep_tuning_visible: true,
            hide_cursor_while_playing: false,
            highlight_notes_during_playback: true,
            display_moving_bar_during_playback: true,
            enable_bank_selection: true,
            rewind_on_stop: true,
            preferred_midi_port: String::new(),
            metronome_enabled: false,
            metronome_volume: 96,
            accent_first_beat: true,
            metronome_drum: 37,
            preview_note_duration_ms: 320,
            zoom: 1.0,
            active_theme_name: DEFAULT_THEME_NAME.to_string(),
            fonts: FontSettings::default(),
            recent_files: Vec::new(),
            debug: false,
            display_toolbar_labels: false,
            modern_toolbar: true,
            #[cfg(target_os = "macos")]
            show_window_menus: false,
            midi_import_detect_atrs: true,
            midi_import_smart_rhythm_dp: true,
            midi_import_cluster_strums: true,
            midi_import_sustain_pedal: true,
            midi_import_tuning_mode: MidiImportTuningMode::Smart,
            midi_import_user_tuning_mode: MidiImportUserTuningMode::Off,
            midi_import_try_user_tunings: false,
            midi_import_freeform_8strings: true,
            midi_import_octave_shift: true,
            midi_import_collision_fallback: true,
            midi_import_split_and_consolidate: true,
            midi_import_place_stops: true,
            midi_import_skip_close_stops: false,
            midi_import_stop_gap_spaces: 1,
            midi_import_soft_velocity: true,
            midi_import_sustain_aware_strings: true,
            midi_import_time_weighted_shifts: true,
            midi_import_ergonomic_stretch: true,
            midi_import_minimize_string_skips: true,
            midi_import_detect_non_ringing: true,
            midi_import_detect_muted_strings: false,
            midi_import_infer_strums: true,
            midi_import_infer_guitar_articulations: true,
            seen_extended_format_notice: false,
            themes: builtin_themes(),
            user_tunings: Vec::new(),
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "preset".to_string()
    } else {
        trimmed.to_string()
    }
}

impl AppOptions {
    pub fn active_theme(&self) -> Option<&Theme> {
        self.themes.iter().find(|t| t.name == self.active_theme_name)
    }

    pub fn active_colors(&self) -> ThemeColors {
        self.active_theme()
            .map(|t| t.colors.clone())
            .unwrap_or_else(|| builtin_themes()[0].colors.clone())
    }

    pub fn active_normal_font(&self) -> f32 {
        self.active_theme()
            .map_or(self.fonts.normal_size, |t| t.font_normal_size)
            .clamp(9.0, 20.0)
    }

    pub fn active_small_font(&self) -> f32 {
        self.active_theme()
            .map_or(self.fonts.small_size, |t| t.font_small_size)
            .clamp(8.0, 16.0)
    }

    pub fn active_horizontal_padding(&self) -> f32 {
        self.active_theme()
            .map_or(default_horizontal_padding(), |t| t.horizontal_padding)
            .clamp(0.0, 20.0)
    }

    pub fn active_draw_track_effect_box(&self) -> bool {
        self.active_theme()
            .map_or(true, |t| t.draw_track_effect_box)
    }

    pub fn active_show_subdivision_lines(&self) -> bool {
        self.active_theme()
            .map_or(true, |t| t.show_subdivision_lines)
    }

    pub fn app_data_dir() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        if let Some(home) = std::env::var_os("HOME") {
            return Some(PathBuf::from(home).join("Library/Application Support/Downstroke"));
        }
        #[cfg(target_os = "windows")]
        let base = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        #[cfg(target_os = "macos")]
        let base = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("Library").join("Application Support"));
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            });
        base.map(|p| p.join("rabit"))
    }

    pub fn config_path() -> Option<PathBuf> {
        Self::app_data_dir().map(|d| d.join("options.json"))
    }

    pub fn themes_dir() -> Option<PathBuf> {
        Self::app_data_dir().map(|d| d.join("themes"))
    }

    pub fn tuning_dir() -> Option<PathBuf> {
        Self::app_data_dir().map(|d| d.join("tuning"))
    }

    pub fn skills_dir() -> Option<PathBuf> {
        Self::app_data_dir().map(|d| d.join("skills"))
    }

    pub fn quantize_zoom(z: f32) -> f32 {
        let pct = (z * 100.0).round() as i32;
        let snapped = (((pct + 2) / 5) * 5).clamp(60, 220);
        snapped as f32 / 100.0
    }

    pub fn write_debug_report(action: &str, stem: &str, contents: &str) -> Option<PathBuf> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(1);

        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("debug"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("debug"));
            }
        }
        if let Some(app_dir) = Self::app_data_dir() {
            candidates.push(app_dir.join("debug"));
        }

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_stem = sanitize_filename(stem);
        let file_name = format!("{seq:03}_{action}_{safe_stem}.txt");

        for dir in candidates {
            if std::fs::create_dir_all(&dir).is_ok() {
                let path = dir.join(&file_name);
                if std::fs::write(&path, contents.as_bytes()).is_ok() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// First launch after the rename: copies settings, themes and tunings from the
    /// old Rabit folder (left in place) so nothing has to be set up again.
    #[cfg(target_os = "macos")]
    fn import_rabit_settings() {
        fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
            std::fs::create_dir_all(to)?;
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                let dest = to.join(entry.file_name());
                if entry.file_type()?.is_dir() {
                    copy_dir(&entry.path(), &dest)?;
                } else {
                    std::fs::copy(entry.path(), &dest)?;
                }
            }
            Ok(())
        }
        let Some(new_dir) = Self::app_data_dir() else { return };
        let old_dir = new_dir.with_file_name("Rabit");
        if new_dir.exists() || !old_dir.join("options.json").exists() {
            return;
        }
        if let Err(err) = copy_dir(&old_dir, &new_dir) {
            eprintln!("Could not copy settings from {}: {err}", old_dir.display());
        }
    }

    pub fn load() -> Self {
        #[cfg(target_os = "macos")]
        Self::import_rabit_settings();
        let mut opts = if let Some(path) = Self::config_path() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<AppOptions>(&raw).ok())
                .unwrap_or_default()
        } else {
            Self::default()
        };

        opts.zoom = Self::quantize_zoom(opts.zoom);
        opts.midi_import_stop_gap_spaces = opts.midi_import_stop_gap_spaces.clamp(1, 3);
        if opts.midi_import_try_user_tunings
            && opts.midi_import_user_tuning_mode == MidiImportUserTuningMode::Off
        {
            opts.midi_import_user_tuning_mode = MidiImportUserTuningMode::PreferZeroDrop;
        }
        opts.midi_import_try_user_tunings =
            opts.midi_import_user_tuning_mode != MidiImportUserTuningMode::Off;
        opts.themes = Self::load_themes_from_disk();
        opts.user_tunings = Self::load_user_tunings_from_disk();

        // One-time migration from legacy options.json schemes array if present
        if let Some(path) = Self::config_path() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(arr) = val.get("schemes").and_then(|v| v.as_array()) {
                        for item in arr {
                            if let Ok(legacy_theme) = serde_json::from_value::<Theme>(item.clone()) {
                                if !legacy_theme.built_in
                                    && !opts.themes.iter().any(|t| t.name == legacy_theme.name)
                                {
                                    let _ = Self::save_theme_file(&legacy_theme);
                                    opts.themes.push(legacy_theme);
                                }
                            }
                        }
                    }
                }
            }
        }

        if !opts.themes.iter().any(|t| t.name == opts.active_theme_name) {
            opts.active_theme_name = DEFAULT_THEME_NAME.to_string();
        }
        opts
    }

    pub fn load_themes_from_disk() -> Vec<Theme> {
        let mut themes = builtin_themes();
        if let Some(dir) = Self::themes_dir() {
            let _ = std::fs::create_dir_all(&dir);
            // Export built-in themes into themes/ if not already present so users can inspect/share them
            for bt in &themes {
                let p = dir.join(format!("{}.json", sanitize_filename(&bt.name)));
                if !p.exists() {
                    if let Ok(json) = serde_json::to_string_pretty(bt) {
                        let _ = std::fs::write(p, json);
                    }
                }
            }
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                        if let Ok(raw) = std::fs::read_to_string(&path) {
                            if let Ok(parsed) = serde_json::from_str::<Theme>(&raw) {
                                // macOS: skip built-in themes exported by older builds that no longer ship.
                                #[cfg(target_os = "macos")]
                                if parsed.built_in && !themes.iter().any(|t| t.name == parsed.name) {
                                    continue;
                                }
                                if let Some(existing) = themes.iter_mut().find(|t| t.name == parsed.name) {
                                    *existing = parsed;
                                } else {
                                    themes.push(parsed);
                                }
                            }
                        }
                    }
                }
            }
        }
        themes
    }

    pub fn save_theme_file(theme: &Theme) -> Result<(), String> {
        let Some(dir) = Self::themes_dir() else {
            return Err("Config directory unavailable".to_string());
        };
        std::fs::create_dir_all(&dir).map_err(|e| format!("Failed creating themes dir: {e}"))?;
        let path = dir.join(format!("{}.json", sanitize_filename(&theme.name)));
        let json = serde_json::to_string_pretty(theme).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| format!("Failed writing theme file: {e}"))
    }

    pub fn delete_theme_file(name: &str) {
        if let Some(dir) = Self::themes_dir() {
            let path = dir.join(format!("{}.json", sanitize_filename(name)));
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn load_user_tunings_from_disk() -> Vec<UserTuningPreset> {
        let mut list = Vec::new();
        let Some(dir) = Self::tuning_dir() else {
            return list;
        };
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                    if let Ok(raw) = std::fs::read_to_string(&path) {
                        if let Ok(preset) = serde_json::from_str::<UserTuningPreset>(&raw) {
                            list.push(preset);
                        }
                    }
                }
            }
        }
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    fn tuning_file_path(kind: InstrumentKind, name: &str) -> Option<PathBuf> {
        let kind_tag = format!("{kind:?}");
        Self::tuning_dir().map(|d| d.join(format!("{}_{}.json", kind_tag, sanitize_filename(name))))
    }

    pub fn save_user_tuning(&mut self, preset: UserTuningPreset) {
        if let Some(dir) = Self::tuning_dir() {
            let _ = std::fs::create_dir_all(&dir);
        }
        if preset.is_default {
            for existing in &mut self.user_tunings {
                if existing.instrument_kind == preset.instrument_kind && existing.is_default {
                    existing.is_default = false;
                    if let Some(p) = Self::tuning_file_path(existing.instrument_kind, &existing.name) {
                        if let Ok(j) = serde_json::to_string_pretty(existing) {
                            let _ = std::fs::write(p, j);
                        }
                    }
                }
            }
        }
        if let Some(idx) = self
            .user_tunings
            .iter()
            .position(|t| t.instrument_kind == preset.instrument_kind && t.name == preset.name)
        {
            self.user_tunings[idx] = preset.clone();
        } else {
            self.user_tunings.push(preset.clone());
        }
        if let Some(p) = Self::tuning_file_path(preset.instrument_kind, &preset.name) {
            if let Ok(json) = serde_json::to_string_pretty(&preset) {
                let _ = std::fs::write(p, json);
            }
        }
    }

    pub fn delete_user_tuning(&mut self, kind: InstrumentKind, name: &str) {
        self.user_tunings
            .retain(|t| !(t.instrument_kind == kind && t.name == name));
        if let Some(p) = Self::tuning_file_path(kind, name) {
            let _ = std::fs::remove_file(p);
        }
    }

    pub fn default_tuning_for(&self, kind: InstrumentKind) -> [i8; 8] {
        self.user_tunings
            .iter()
            .find(|t| t.instrument_kind == kind && t.is_default)
            .map_or_else(|| kind.default_tuning(), |t| t.offsets)
    }

    pub fn record_recent_file(&mut self, path: &std::path::Path) {
        let raw = path.to_string_lossy().into_owned();
        let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();
        if cleaned.trim().is_empty() {
            return;
        }
        #[cfg(target_os = "windows")]
        self.recent_files
            .retain(|existing| !existing.eq_ignore_ascii_case(&cleaned));
        #[cfg(not(target_os = "windows"))]
        self.recent_files.retain(|existing| existing != &cleaned);

        self.recent_files.insert(0, cleaned);
        self.recent_files.truncate(10);
        self.save();
    }

    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(path, json);
            }
        }
    }
}
