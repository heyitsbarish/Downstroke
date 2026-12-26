use crate::editor::{EditorState, SelectionRange};
use crate::midi::PlaybackShared;
use crate::model::{
    track_fx, track_instrument_emoji, Song, Track, MUTED_STRING, STOPPED_STRING,
};
use crate::rbt_ext::parse_hex_rgb;
use crate::theme::{AppOptions, ThemeColors};
use egui::{
    Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as icon;

#[derive(Clone, Debug)]
pub enum CanvasAction {
    None,
    PreviewSpace,
    SyncTrackMix,
    SeekPlayback(usize),
    OpenTrackEffects,
    OpenFadeSlide,
    OpenTrackProperties(usize),
    OpenAddTrack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderBtnContext {
    TextLines(usize),
    Collapse(usize),
}

#[derive(Clone, Debug, Default)]
pub struct CanvasScrollState {
    pub scroll_to_cursor: bool,
    pub pending_scroll_x: Option<f32>,
    pub pending_scroll_y: Option<f32>,
    pub last_scroll_x: f32,
    pub last_scroll_y: f32,
    pub last_view_grid_w: f32,
    pub last_viewport_w: f32,
    pub last_viewport_h: f32,
    pub last_followed_playhead: Option<usize>,
    pub context_track_idx: Option<usize>,
    pub context_header_btn: Option<HeaderBtnContext>,
    pub wheel_accum_y: f32,
    pub suppress_wheel_tail: bool,
    pub drag_selecting: bool,
}

#[derive(Clone, Copy, Debug)]
struct SpaceLayout {
    x: f32,
    w: f32,
    plain_start: f64,
}

struct TrackLayout {
    track_idx: usize,
    y_top: f32,
    y_bottom: f32,
    expand_t: f32,
    string_ys: Vec<f32>,
    top_text_y: Option<f32>,
    bottom_text_y: Option<f32>,
    fx_y: f32,
    spaces: Vec<SpaceLayout>,
}

struct PlainTimeGrid {
    plain_x: Vec<f32>,
    plain_w: Vec<f32>,
}

impl PlainTimeGrid {
    fn build(song: &Song, zoom: f32, normal_font: f32, horizontal_padding: f32) -> Self {
        let h_pad = horizontal_padding.clamp(0.0, 20.0);
        let base_col_w = (11.0 + h_pad) * zoom;
        let total_plain = song.plain_space_count.max(16);
        let mut plain_w = vec![base_col_w; total_plain + 2];

        for tr in &song.tracks {
            let positions = tr.space_plain_positions();
            let str_count = (tr.string_count as usize).min(8);
            for (sp_idx, &(plain_start, factor)) in positions.iter().enumerate() {
                let Some(space) = tr.spaces.get(sp_idx) else { continue };
                let is_atr = space.atr.is_some_and(|a| !a.is_normal());
                let mut max_chars = 0usize;
                for s in 0..str_count {
                    let note = space.notes[s];
                    let eff = space.effects[s];
                    if note == 0 && eff == 0 {
                        continue;
                    }
                    let chars = if note == MUTED_STRING || note == STOPPED_STRING {
                        1
                    } else if note >= 0x80 {
                        let fret = note - 0x80;
                        let digits = if fret >= 10 { 2 } else { 1 };
                        if eff == 0x28 {
                            digits + 2
                        } else if (32..=126).contains(&eff) {
                            digits + 1
                        } else {
                            digits
                        }
                    } else if (32..=126).contains(&eff) {
                        1
                    } else {
                        0
                    };
                    max_chars = max_chars.max(chars);
                }

                // Pad around multi-digit/effect notes so adjacent numbers never run together
                let badge_px = if max_chars > 0 {
                    (max_chars as f32) * (normal_font * 0.60) + (3.5 + h_pad * 0.55) * zoom
                } else {
                    0.0
                };
                if is_atr || badge_px > base_col_w {
                    let needed_slot = badge_px.max((11.5 + h_pad * 0.55) * zoom);
                    let req_plain_w = (needed_slot / factor.max(0.03) as f32)
                        .min(base_col_w * 16.0)
                        .max(base_col_w);
                    let p0 = (plain_start + 1e-6).floor() as usize;
                    let p1 = ((plain_start + factor - 1e-6).floor() as usize).max(p0);
                    for p in p0..=p1.min(plain_w.len() - 1) {
                        plain_w[p] = plain_w[p].max(req_plain_w);
                    }
                }
            }
        }

        let mut plain_x = Vec::with_capacity(plain_w.len() + 1);
        let mut acc = 0.0f32;
        for &w in &plain_w {
            plain_x.push(acc);
            acc += w;
        }
        plain_x.push(acc);

        Self { plain_x, plain_w }
    }

    fn map_plain(&self, p_float: f64) -> f32 {
        let p = p_float.max(0.0);
        let max_idx = self.plain_w.len().saturating_sub(1);
        let idx = (p.floor() as usize).min(max_idx);
        let frac = (p - (idx as f64)).clamp(0.0, 1.0) as f32;
        self.plain_x[idx] + frac * self.plain_w[idx]
    }

    fn plain_col_x(&self, p: usize) -> f32 {
        self.plain_x.get(p).copied().unwrap_or_else(|| {
            let last_x = *self.plain_x.last().unwrap_or(&0.0);
            let extra = p.saturating_sub(self.plain_x.len().saturating_sub(1));
            last_x + (extra as f32) * (*self.plain_w.last().unwrap_or(&15.5))
        })
    }

    fn plain_col_w(&self, p: usize) -> f32 {
        self.plain_w.get(p).copied().unwrap_or_else(|| *self.plain_w.last().unwrap_or(&15.5))
    }
}

fn compute_space_layouts(tr: &Track, grid: &PlainTimeGrid) -> Vec<SpaceLayout> {
    tr.space_plain_positions()
        .into_iter()
        .map(|(plain_start, factor)| {
            let x = grid.map_plain(plain_start);
            let x_end = grid.map_plain(plain_start + factor);
            SpaceLayout {
                x,
                w: (x_end - x).max(10.0),
                plain_start,
            }
        })
        .collect()
}

pub fn render_tab_canvas(
    ui: &mut Ui,
    editor: &mut EditorState,
    options: &AppOptions,
    playback: PlaybackShared,
    scroll: &mut CanvasScrollState,
    dialog_open: bool,
) -> CanvasAction {
    let colors = options.active_colors();
    let zoom = options.zoom.clamp(0.6, 2.2);
    let row_h = 15.0 * zoom;
    let ruler_h = 28.0 * zoom;
    let track_header_h = 18.0 * zoom;
    let fx_row_h = 16.0 * zoom;
    let track_gap = 10.0 * zoom;

    let normal_font = (options.active_normal_font() * zoom).clamp(8.0, 28.0);
    let small_font = (options.active_small_font() * zoom).clamp(7.0, 22.0);
    let h_pad = options.active_horizontal_padding();

    let mut max_lbl_w = 10.0 * zoom;
    for tr in &editor.song.tracks {
        for vs in 0..(tr.string_count as usize) {
            let ls = EditorState::visual_to_logical(tr, vs as isize);
            let lbl = tr.string_label(ls);
            let w = ui
                .painter()
                .layout_no_wrap(lbl, FontId::monospace(normal_font), Color32::WHITE)
                .size()
                .x;
            max_lbl_w = max_lbl_w.max(w);
        }
    }
    let gutter_w = (max_lbl_w + 14.0 * zoom).max(24.0 * zoom);

    let time_grid = PlainTimeGrid::build(&editor.song, zoom, normal_font, h_pad);

    let bg_color = ThemeColors::c(colors.background);
    let line_color = ThemeColors::c(colors.lines);
    let bar_color = ThemeColors::c(colors.bar_lines);
    let tuning_color = ThemeColors::c(colors.tuning_text);
    let num_color = ThemeColors::c(colors.numbers);
    let eff_color = ThemeColors::c(colors.effects);
    let fx_color = ThemeColors::c(colors.track_effects);
    let draw_fx_box = options.active_draw_track_effect_box();
    let show_subdivisions = options.active_show_subdivision_lines();
    let (fx_box_fill, fx_box_letter, fx_box_border) =
        ThemeColors::track_effect_box_colors(colors.track_effects, colors.background);
    let playhead_color = ThemeColors::c(colors.playback_line);
    let text_line_color = ThemeColors::c(colors.blank_line_text);
    let hi_color = ThemeColors::c(colors.note_highlight);
    let accent_color = ThemeColors::c(colors.accent);
    let chrome_surface = ThemeColors::c(colors.chrome_surface);
    let chrome_border = ThemeColors::c(colors.chrome_border);
    let chrome_fg = ThemeColors::contrast_fg(colors.chrome_surface);

    let mut action = CanvasAction::None;

    // Precompute vertical and horizontal (dynamic ATR-aware) track layouts
    let mut layouts = Vec::with_capacity(editor.song.tracks.len());
    let mut cur_y = ruler_h + 6.0 * zoom;
    let mut max_grid_w = time_grid.plain_col_x(editor.song.plain_space_count.max(16));
    for (ti, tr) in editor.song.tracks.iter().enumerate() {
        let expand_t = ui.ctx().animate_value_with_time(
            egui::Id::new(("rabit_track_expand_anim", tr.uid)),
            if tr.ui_collapsed { 0.0 } else { 1.0 },
            0.14,
        );
        if (expand_t < 0.999 && !tr.ui_collapsed) || (expand_t > 0.01 && tr.ui_collapsed) {
            ui.ctx().request_repaint();
        }

        let y_top = cur_y;
        cur_y += track_header_h;
        let mut body_y = cur_y;
        let top_text_y = if tr.show_top_line_text && !tr.ui_hide_text {
            let y = body_y + row_h * 0.5;
            body_y += row_h;
            Some(y)
        } else {
            None
        };
        let mut string_ys = Vec::with_capacity(tr.string_count as usize);
        for _ in 0..(tr.string_count as usize) {
            string_ys.push(body_y + row_h * 0.5);
            body_y += row_h;
        }
        let bottom_text_y = if tr.show_bottom_line_text && !tr.ui_hide_text {
            let y = body_y + row_h * 0.5;
            body_y += row_h;
            Some(y)
        } else {
            None
        };
        let fx_y = body_y + fx_row_h * 0.5;
        body_y += fx_row_h;

        let full_body_h = body_y - (y_top + track_header_h);
        let visible_body_h = if expand_t <= 0.01 {
            0.0
        } else {
            full_body_h * expand_t
        };
        cur_y = y_top + track_header_h + visible_body_h;
        let y_bottom = cur_y;
        let spaces = compute_space_layouts(tr, &time_grid);
        if let Some(last) = spaces.last() {
            max_grid_w = max_grid_w.max(last.x + last.w);
        }
        layouts.push(TrackLayout {
            track_idx: ti,
            y_top,
            y_bottom,
            expand_t,
            string_ys,
            top_text_y,
            bottom_text_y,
            fx_y,
            spaces,
        });
        cur_y += track_gap * (0.45 + 0.55 * expand_t);
    }

    let total_w = gutter_w + max_grid_w + 48.0 * zoom;
    let total_h = cur_y.max(ui.available_height());

    let mut scroll_area = egui::ScrollArea::both()
        .id_salt("rabit_tab_scroll")
        .auto_shrink([false, false]);

    // Apply cursor jump only if cursor left visible viewport
    if scroll.scroll_to_cursor {
        if let Some(tl) = layouts.get(editor.cursor.track_idx) {
            if let Some(sp_l) = tl.spaces.get(editor.cursor.space_idx) {
                let view_w = if scroll.last_view_grid_w > 40.0 {
                    scroll.last_view_grid_w
                } else {
                    (ui.available_width() - gutter_w).max(120.0)
                };
                let cur_sx = scroll.last_scroll_x;
                if sp_l.x < cur_sx + 6.0 {
                    scroll.pending_scroll_x = Some((sp_l.x - 48.0 * zoom).max(0.0));
                } else if sp_l.x + sp_l.w > cur_sx + view_w - 24.0 * zoom {
                    let target = if options.scroll_bar_at_a_time {
                        let (b0, _) = editor.current_bar_plain_bounds();
                        (time_grid.plain_col_x(b0) - 16.0 * zoom).max(0.0)
                    } else {
                        (sp_l.x + sp_l.w - view_w + 72.0 * zoom).max(0.0)
                    };
                    scroll.pending_scroll_x = Some(target);
                }
            }
        }
        scroll.scroll_to_cursor = false;
    }

    // Mouse-wheel axis lock (never scroll diagonally; skip when a modal dialog is open):
    // 1. If playback is active -> ALWAYS vertical (playback controls horizontal scroll).
    // 2. Else if mouse_wheel_vertical is ON -> ALWAYS vertical.
    // 3. Else (mouse_wheel_vertical is OFF, playback inactive):
    //    - Shift held -> vertical.
    //    - No Shift -> horizontal (bar-at-a-time or smooth).
    let canvas_avail = ui.available_rect_before_wrap();
    let pointer_in_canvas = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|p| canvas_avail.contains(p));
    if !dialog_open && pointer_in_canvas {
        let (ctrl_or_cmd, shift_held, has_fresh_wheel) = ui.ctx().input(|i| {
            let has_ev = i
                .events
                .iter()
                .any(|ev| matches!(ev, egui::Event::MouseWheel { .. }));
            (
                i.modifiers.ctrl || i.modifiers.command,
                i.modifiers.shift,
                has_ev || i.raw_scroll_delta.length_sq() > 0.0001,
            )
        });

        if ctrl_or_cmd {
            // Ctrl/Cmd + Wheel is reserved for zooming in mod.rs; never scroll the canvas.
            ui.ctx().input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
                i.raw_scroll_delta = Vec2::ZERO;
            });
            scroll.wheel_accum_y = 0.0;
        } else {
            if has_fresh_wheel && !shift_held {
                scroll.suppress_wheel_tail = false;
            }
            let want_vertical =
                playback.is_playing || options.mouse_wheel_vertical || shift_held;

            let pick_dominant = |d: Vec2| -> f32 {
                if d.y.abs() >= d.x.abs() {
                    d.y
                } else {
                    d.x
                }
            };

            if want_vertical {
                scroll.wheel_accum_y = 0.0;
                if shift_held {
                    // egui::ScrollArea swaps vertical wheel deltas into horizontal whenever
                    // modifiers.shift is true. Apply vertical delta directly via pending_scroll_y
                    // and zero ScrollArea's wheel deltas so Shift+Wheel scrolls strictly vertically
                    // without breaking Shift+Click selection inside the canvas.
                    let mut vy = 0.0_f32;
                    ui.ctx().input_mut(|i| {
                        vy = pick_dominant(i.raw_scroll_delta);
                        if vy.abs() < 0.01 {
                            for ev in &i.events {
                                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                                    let d = pick_dominant(*delta);
                                    vy += match unit {
                                        egui::MouseWheelUnit::Line => d * 40.0,
                                        egui::MouseWheelUnit::Page => d * 240.0,
                                        egui::MouseWheelUnit::Point => d,
                                    };
                                }
                            }
                        }
                        i.smooth_scroll_delta = Vec2::ZERO;
                        i.raw_scroll_delta = Vec2::ZERO;
                        for ev in &mut i.events {
                            if let egui::Event::MouseWheel { delta, .. } = ev {
                                *delta = Vec2::ZERO;
                            }
                        }
                    });
                    if vy.abs() > 0.01 {
                        scroll.suppress_wheel_tail = true;
                        let view_h = scroll.last_viewport_h.max(canvas_avail.height());
                        let max_scroll_y = (total_h - view_h).max(0.0);
                        let cur_y = scroll
                            .pending_scroll_y
                            .unwrap_or(scroll.last_scroll_y)
                            .clamp(0.0, max_scroll_y);
                        scroll.pending_scroll_y = Some((cur_y - vy).clamp(0.0, max_scroll_y));
                    }
                } else if scroll.suppress_wheel_tail {
                    ui.ctx().input_mut(|i| {
                        if i.smooth_scroll_delta.length_sq() < 0.01 {
                            scroll.suppress_wheel_tail = false;
                        }
                        i.smooth_scroll_delta = Vec2::ZERO;
                        i.raw_scroll_delta = Vec2::ZERO;
                    });
                } else {
                    // Strictly vertical: keep dominant axis in Y and force X = 0.
                    ui.ctx().input_mut(|i| {
                        for ev in &mut i.events {
                            if let egui::Event::MouseWheel { delta, .. } = ev {
                                *delta = Vec2::new(0.0, pick_dominant(*delta));
                            }
                        }
                        i.smooth_scroll_delta =
                            Vec2::new(0.0, pick_dominant(i.smooth_scroll_delta));
                        i.raw_scroll_delta = Vec2::new(0.0, pick_dominant(i.raw_scroll_delta));
                    });
                }
            } else if scroll.suppress_wheel_tail {
                scroll.wheel_accum_y = 0.0;
                ui.ctx().input_mut(|i| {
                    if i.smooth_scroll_delta.length_sq() < 0.01 {
                        scroll.suppress_wheel_tail = false;
                    }
                    i.smooth_scroll_delta = Vec2::ZERO;
                    i.raw_scroll_delta = Vec2::ZERO;
                });
            } else if options.scroll_bar_at_a_time {
                // Horizontal bar-at-a-time: always zero ScrollArea wheel deltas so leftover
                // vertical/horizontal smooth momentum cannot trigger diagonal scrolling.
                let mut bar_steps = 0_i32;
                let mut had_wheel_ev = false;
                ui.ctx().input_mut(|i| {
                    for ev in &mut i.events {
                        if let egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } = ev
                        {
                            if !modifiers.ctrl && !modifiers.command && !modifiers.shift {
                                let primary_delta = pick_dominant(*delta);
                                if primary_delta.abs() > 0.0 {
                                    had_wheel_ev = true;
                                    match unit {
                                        egui::MouseWheelUnit::Line
                                        | egui::MouseWheelUnit::Page => {
                                            bar_steps += if primary_delta < 0.0 { 1 } else { -1 };
                                        }
                                        egui::MouseWheelUnit::Point => {
                                            scroll.wheel_accum_y += primary_delta;
                                            while scroll.wheel_accum_y <= -28.0 {
                                                bar_steps += 1;
                                                scroll.wheel_accum_y += 28.0;
                                            }
                                            while scroll.wheel_accum_y >= 28.0 {
                                                bar_steps -= 1;
                                                scroll.wheel_accum_y -= 28.0;
                                            }
                                        }
                                    }
                                }
                                *delta = Vec2::ZERO;
                            }
                        }
                    }
                    if !had_wheel_ev {
                        let fallback_delta = pick_dominant(i.raw_scroll_delta);
                        if fallback_delta.abs() > 0.01 {
                            bar_steps += if fallback_delta < 0.0 { 1 } else { -1 };
                        }
                    }
                    i.smooth_scroll_delta = Vec2::ZERO;
                    i.raw_scroll_delta = Vec2::ZERO;
                });

                if bar_steps != 0 {
                    let bars = editor.song.sorted_bar_starts();
                    if !bars.is_empty() {
                        let view_w = scroll.last_viewport_w.max(ui.available_width());
                        let max_scroll_x = (total_w - view_w).max(0.0);
                        let snap_for_bar = |b_plain: usize| -> f32 {
                            if b_plain == 0 {
                                0.0
                            } else {
                                (time_grid.plain_col_x(b_plain) - 12.0 * zoom)
                                    .clamp(0.0, max_scroll_x)
                            }
                        };
                        let mut cur_x = scroll
                            .pending_scroll_x
                            .unwrap_or(scroll.last_scroll_x)
                            .clamp(0.0, max_scroll_x);
                        if bar_steps > 0 {
                            for _ in 0..bar_steps {
                                if let Some(&next_b) =
                                    bars.iter().find(|&&b| snap_for_bar(b) > cur_x + 2.0)
                                {
                                    cur_x = snap_for_bar(next_b);
                                }
                            }
                        } else {
                            for _ in 0..(-bar_steps) {
                                if let Some(&prev_b) =
                                    bars.iter().rfind(|&&b| snap_for_bar(b) < cur_x - 2.0)
                                {
                                    cur_x = snap_for_bar(prev_b);
                                } else {
                                    cur_x = 0.0;
                                }
                            }
                        }
                        scroll.pending_scroll_x = Some(cur_x);
                    }
                }
            } else {
                // Smooth horizontal scrolling: keep dominant axis in X and force Y = 0.
                scroll.wheel_accum_y = 0.0;
                ui.ctx().input_mut(|i| {
                    for ev in &mut i.events {
                        if let egui::Event::MouseWheel { delta, .. } = ev {
                            *delta = Vec2::new(pick_dominant(*delta), 0.0);
                        }
                    }
                    i.smooth_scroll_delta =
                        Vec2::new(pick_dominant(i.smooth_scroll_delta), 0.0);
                    i.raw_scroll_delta = Vec2::new(pick_dominant(i.raw_scroll_delta), 0.0);
                });
            }
        }
    }

    if let Some(target_x) = scroll.pending_scroll_x.take() {
        scroll_area = scroll_area.horizontal_scroll_offset(target_x.max(0.0));
    }
    if let Some(target_y) = scroll.pending_scroll_y.take() {
        scroll_area = scroll_area.vertical_scroll_offset(target_y.max(0.0));
    }

    let mut hovered_note_tip: Option<(Rect, String)> = None;
    let mut secondary_click_track: Option<usize> = None;

    let scroll_out = scroll_area.show(ui, |ui| {
        let (alloc_rect, response) =
            ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::click_and_drag());
        let clip = ui.clip_rect();
        let origin = alloc_rect.min;
        let painter = ui.painter_at(clip);

        // Background
        painter.rect_filled(clip, CornerRadius::ZERO, bg_color);

        let scroll_x = (clip.left() - origin.x).max(0.0);
        let grid_origin_x = origin.x + gutter_w;
        let vis_min_x = (scroll_x - 64.0 * zoom).max(0.0);
        let vis_max_x = scroll_x + clip.width() + 64.0 * zoom;

        // Determine visible plain columns from dynamic plain_x prefix sums
        let vis_start_col = time_grid
            .plain_x
            .partition_point(|&x| x < vis_min_x)
            .saturating_sub(1);
        let vis_end_col = time_grid
            .plain_x
            .partition_point(|&x| x <= vis_max_x)
            .min(editor.song.plain_space_count);

        // 1. Selection Highlights
        if let Some(sel) = editor.selection {
            draw_selection_overlay(
                &painter,
                &layouts,
                sel,
                editor.select_all_tracks,
                grid_origin_x,
                origin.y,
                row_h,
                ThemeColors::ca(colors.accent, 52),
                ThemeColors::ca(colors.accent, 140),
            );
        }

        let hover_pos = ui.ctx().pointer_hover_pos();

        let bars = editor.song.sorted_bar_starts();
        let ch_map = editor.song.compute_midi_channel_map();
        let pointer_click = if response.clicked() {
            response.interact_pointer_pos()
        } else {
            None
        };
        let secondary_click_pos = if response.secondary_clicked() {
            response.interact_pointer_pos()
        } else {
            None
        };
        let mut sec_header_btn: Option<HeaderBtnContext> = None;
        let mut clicked_header_btn = false;
        let mut toggle_mute: Option<usize> = None;
        let mut toggle_solo: Option<usize> = None;
        let mut toggle_hide_text: Option<usize> = None;
        let mut toggle_collapse: Option<usize> = None;
        let active_plain = editor
            .song
            .tracks
            .get(editor.cursor.track_idx)
            .map_or(0, |t| t.track_space_to_plain(editor.cursor.space_idx));

        // 2. Track Rows (string lines, notes, text, effects, inline M/S/Text/Eye + title)
        for tl in &layouts {
            let Some(tr) = editor.song.tracks.get(tl.track_idx) else { continue };
            let is_active_track = tl.track_idx == editor.cursor.track_idx;
            let track_rect = Rect::from_min_max(
                Pos2::new(clip.left() + gutter_w, origin.y + tl.y_top),
                Pos2::new(clip.right(), origin.y + tl.y_bottom),
            );
            if !clip.intersects(track_rect) {
                continue;
            }

            if tl.expand_t > 0.01 {
                let body_clip = clip.intersect(Rect::from_min_max(
                    Pos2::new(clip.left() + gutter_w, origin.y + tl.y_top + track_header_h),
                    Pos2::new(clip.right(), origin.y + tl.y_bottom),
                ));
                let body_painter = if tl.expand_t < 0.999 {
                    painter.with_clip_rect(body_clip)
                } else {
                    painter.clone()
                };

                // String horizontal lines
                let line_x0 = (clip.left() + gutter_w).max(grid_origin_x);
                let track_end_x = tl
                    .spaces
                    .last()
                    .map_or(time_grid.plain_col_x(editor.song.plain_space_count), |l| l.x + l.w);
                let line_x1 = (grid_origin_x + track_end_x).min(clip.right());
                for &sy in &tl.string_ys {
                    let y = origin.y + sy;
                    body_painter.line_segment(
                        [Pos2::new(line_x0, y), Pos2::new(line_x1, y)],
                        Stroke::new(1.0_f32, line_color),
                    );
                }

                // Subtle beat subdivision lines aligned to note centers (per-theme toggle)
                if show_subdivisions {
                    for plain_sp in vis_start_col..=vis_end_col {
                        let is_bar = editor.song.bar_lines.contains_key(&plain_sp);
                        let bar_start = bars.iter().copied().rfind(|&b| b <= plain_sp).unwrap_or(0);
                        let pos_in_bar = plain_sp.saturating_sub(bar_start);
                        if !is_bar && pos_in_bar % 4 == 0 {
                            let x = grid_origin_x
                                + time_grid.plain_col_x(plain_sp)
                                + time_grid.plain_col_w(plain_sp) * 0.5;
                            let top_y = origin.y + tl.string_ys.first().copied().unwrap_or(tl.y_top);
                            let bot_y = origin.y + tl.string_ys.last().copied().unwrap_or(tl.y_bottom);
                            body_painter.line_segment(
                                [Pos2::new(x, top_y), Pos2::new(x, bot_y)],
                                Stroke::new(1.0_f32, ThemeColors::ca(colors.lines, 90)),
                            );
                        }
                    }
                }

                // Bar lines & repeats for this track
                let staff_top = origin.y + tl.string_ys.first().copied().unwrap_or(tl.y_top);
                let staff_bot = origin.y + tl.string_ys.last().copied().unwrap_or(tl.y_bottom);
                for (&pos, &bl) in &editor.song.bar_lines {
                    if pos + 1 < vis_start_col || pos > vis_end_col + 1 {
                        continue;
                    }
                    let x = grid_origin_x + time_grid.plain_col_x(pos);
                    if bl.is_double_bar && !bl.is_open_repeat && !bl.is_close_repeat {
                        body_painter.line_segment(
                            [Pos2::new(x - 2.0, staff_top), Pos2::new(x - 2.0, staff_bot)],
                            Stroke::new(1.6_f32, bar_color),
                        );
                        body_painter.line_segment(
                            [Pos2::new(x + 2.0, staff_top), Pos2::new(x + 2.0, staff_bot)],
                            Stroke::new(1.6_f32, bar_color),
                        );
                    } else {
                        body_painter.line_segment(
                            [Pos2::new(x, staff_top), Pos2::new(x, staff_bot)],
                            Stroke::new(1.5_f32, bar_color),
                        );
                    }
                    if bl.is_open_repeat {
                        let mid = (staff_top + staff_bot) * 0.5;
                        body_painter.line_segment(
                            [Pos2::new(x + 3.0, staff_top), Pos2::new(x + 3.0, staff_bot)],
                            Stroke::new(2.2_f32, accent_color),
                        );
                        body_painter.circle_filled(
                            Pos2::new(x + 8.0, mid - 5.0 * zoom),
                            2.2 * zoom,
                            accent_color,
                        );
                        body_painter.circle_filled(
                            Pos2::new(x + 8.0, mid + 5.0 * zoom),
                            2.2 * zoom,
                            accent_color,
                        );
                    }
                    if bl.is_close_repeat {
                        let mid = (staff_top + staff_bot) * 0.5;
                        body_painter.line_segment(
                            [Pos2::new(x - 3.0, staff_top), Pos2::new(x - 3.0, staff_bot)],
                            Stroke::new(2.2_f32, accent_color),
                        );
                        body_painter.circle_filled(
                            Pos2::new(x - 8.0, mid - 5.0 * zoom),
                            2.2 * zoom,
                            accent_color,
                        );
                        body_painter.circle_filled(
                            Pos2::new(x - 8.0, mid + 5.0 * zoom),
                            2.2 * zoom,
                            accent_color,
                        );
                        body_painter.text(
                            Pos2::new(x - 4.0, staff_top - 8.0 * zoom),
                            Align2::RIGHT_CENTER,
                            format!("x{}", bl.repeat_count),
                            FontId::monospace(small_font),
                            accent_color,
                        );
                    }
                }

                // Playback moving bar
                if playback.is_playing && options.display_moving_bar_during_playback {
                    let px = grid_origin_x
                        + time_grid.plain_col_x(playback.current_plain_space)
                        + time_grid.plain_col_w(playback.current_plain_space) * 0.5;
                    if px >= clip.left() && px <= clip.right() {
                        body_painter.line_segment(
                            [Pos2::new(px, origin.y + tl.y_top), Pos2::new(px, origin.y + tl.y_bottom)],
                            Stroke::new(2.0_f32, ThemeColors::ca(colors.playback_line, 215)),
                        );
                    }
                }

                // Visible spaces using dynamic fractional ATR positions
                for (sp_idx, sp_l) in tl.spaces.iter().enumerate() {
                    if sp_l.x + sp_l.w < vis_min_x || sp_l.x > vis_max_x {
                        continue;
                    }
                    let Some(space) = tr.spaces.get(sp_idx) else { continue };
                    let cell_x = grid_origin_x + sp_l.x + sp_l.w * 0.5;

                    // Contiguous ATR region bracket & ratio label (drawn BEFORE track header text so header masks it)
                    if let Some(atr) = space.atr {
                        if !atr.is_normal() {
                            let prev_same = sp_idx > 0 && tr.spaces[sp_idx - 1].atr == Some(atr);
                            if !prev_same {
                                let mut end_idx = sp_idx;
                                while end_idx + 1 < tr.spaces.len()
                                    && tr.spaces[end_idx + 1].atr == Some(atr)
                                {
                                    end_idx += 1;
                                }
                                let run_x0 = grid_origin_x + sp_l.x + 2.0;
                                let run_x1 = grid_origin_x
                                    + tl.spaces[end_idx].x
                                    + tl.spaces[end_idx].w
                                    - 2.0;
                                let atr_y = origin.y + tl.y_top + track_header_h - 3.0;
                                painter.line_segment(
                                    [Pos2::new(run_x0, atr_y), Pos2::new(run_x1, atr_y)],
                                    Stroke::new(1.0_f32, ThemeColors::ca(colors.track_effects, 150)),
                                );
                                painter.text(
                                    Pos2::new((run_x0 + run_x1) * 0.5, atr_y - 1.0),
                                    Align2::CENTER_BOTTOM,
                                    format!("{}:{}", atr.num, atr.den),
                                    FontId::monospace((small_font * 0.85).max(7.0)),
                                    fx_color,
                                );
                            }
                        }
                    }

                    // Top text line
                    if let (Some(ty), Some(ch_b)) = (tl.top_text_y, space.top_text) {
                        let ch = ch_b as char;
                        body_painter.text(
                            Pos2::new(cell_x, origin.y + ty),
                            Align2::CENTER_CENTER,
                            ch.to_string(),
                            FontId::monospace(small_font),
                            text_line_color,
                        );
                    }

                    // Bottom text line
                    if let (Some(by), Some(ch_b)) = (tl.bottom_text_y, space.bottom_text) {
                        let ch = ch_b as char;
                        body_painter.text(
                            Pos2::new(cell_x, origin.y + by),
                            Align2::CENTER_CENTER,
                            ch.to_string(),
                            FontId::monospace(small_font),
                            text_line_color,
                        );
                    }

                    let plain_bucket = (sp_l.plain_start + 1e-6).floor() as usize;
                    let is_playing_col = playback.is_playing
                        && options.highlight_notes_during_playback
                        && playback.current_plain_space == plain_bucket;

                    // Strings
                    for vs in 0..(tr.string_count as usize) {
                        let ls = EditorState::visual_to_logical(tr, vs as isize);
                        let note = space.notes[ls];
                        let eff = space.effects[ls];
                        if note == 0 && eff == 0 {
                            continue;
                        }
                        let cy = origin.y + tl.string_ys[vs];

                        let (label, color) = if note == MUTED_STRING {
                            ("x".to_string(), num_color)
                        } else if note == STOPPED_STRING {
                            ("*".to_string(), num_color)
                        } else if note >= 0x80 {
                            let fret = note - 0x80;
                            if eff == 0x28 {
                                (format!("({fret})"), eff_color)
                            } else if (32..=126).contains(&eff) {
                                (format!("{fret}{}", eff as char), num_color)
                            } else {
                                (fret.to_string(), num_color)
                            }
                        } else if (32..=126).contains(&eff) {
                            ((eff as char).to_string(), eff_color)
                        } else {
                            continue;
                        };

                        // Clear horizontal margin around fret numbers so consecutive notes never visually run together
                        let badge_w = (label.len() as f32 * (normal_font * 0.58) + 4.0 * zoom)
                            .max(11.0 * zoom)
                            .min((sp_l.w - 3.0 * zoom).max(11.0 * zoom));
                        let badge_rect = Rect::from_center_size(
                            Pos2::new(cell_x, cy),
                            Vec2::new(badge_w, row_h - 2.0),
                        );

                        if is_playing_col {
                            body_painter.rect_filled(badge_rect, CornerRadius::same(3), hi_color);
                        } else if !options.draw_numbers_transparently {
                            body_painter.rect_filled(badge_rect, CornerRadius::same(2), bg_color);
                        }

                        body_painter.text(
                            Pos2::new(cell_x, cy),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::monospace(normal_font),
                            color,
                        );

                        if tl.expand_t > 0.5 {
                            if let Some(hp) = hover_pos {
                                if hp.x > clip.left() + gutter_w
                                    && hp.y > clip.top() + ruler_h
                                    && body_clip.contains(hp)
                                    && badge_rect.expand(2.0).contains(hp)
                                {
                                    if let Some(tip) = tr.format_cell_tooltip(sp_idx, ls) {
                                        hovered_note_tip = Some((badge_rect, tip));
                                    }
                                }
                            }
                        }
                    }

                    // Track effects row below staff (base TabIt + Rabit extended events)
                    let base_effs = tr
                        .track_effects
                        .get(&sp_idx)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let plain = tr.track_space_to_plain(sp_idx);
                    let plain_anchor = if tr.plain_to_track_space(plain) == sp_idx {
                        Some(plain)
                    } else {
                        None
                    };
                    let ext_count = tr.ext_event_count_at(sp_idx, plain_anchor);
                    let total_fx_count = base_effs.len() + ext_count;
                    if total_fx_count > 0 {
                        let sym = if total_fx_count > 1 {
                            '+'
                        } else if !base_effs.is_empty() {
                            base_effs[0].letter()
                        } else {
                            tr.ext_single_letter_at(sp_idx, plain_anchor).unwrap_or('+')
                        };
                        let fx_center = Pos2::new(cell_x, origin.y + tl.fx_y);
                        let fx_rect = Rect::from_center_size(
                            fx_center,
                            Vec2::new(
                                (sp_l.w - 3.0).clamp(11.0 * zoom, 15.0 * zoom),
                                fx_row_h - 2.0,
                            ),
                        );
                        let ext_accent = if ext_count > 0 {
                            Some(
                                plain_anchor
                                    .and_then(|p| tr.ext_colors.get(&p))
                                    .and_then(|hex| parse_hex_rgb(hex))
                                    .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                                    .unwrap_or(accent_color),
                            )
                        } else {
                            None
                        };
                        if draw_fx_box {
                            body_painter.rect_filled(fx_rect, CornerRadius::same(2), fx_box_fill);
                        }
                        if let Some(ext_col) = ext_accent {
                            let wash_rect = if draw_fx_box {
                                fx_rect.shrink(1.0)
                            } else {
                                fx_rect
                            };
                            let top_tint = Color32::from_rgba_unmultiplied(
                                ext_col.r(),
                                ext_col.g(),
                                ext_col.b(),
                                8,
                            );
                            let bot_tint = Color32::from_rgba_unmultiplied(
                                ext_col.r(),
                                ext_col.g(),
                                ext_col.b(),
                                56,
                            );
                            let mut wash = egui::Mesh::default();
                            wash.vertices.push(egui::epaint::Vertex {
                                pos: wash_rect.left_top(),
                                uv: egui::epaint::WHITE_UV,
                                color: top_tint,
                            });
                            wash.vertices.push(egui::epaint::Vertex {
                                pos: wash_rect.right_top(),
                                uv: egui::epaint::WHITE_UV,
                                color: top_tint,
                            });
                            wash.vertices.push(egui::epaint::Vertex {
                                pos: wash_rect.right_bottom(),
                                uv: egui::epaint::WHITE_UV,
                                color: bot_tint,
                            });
                            wash.vertices.push(egui::epaint::Vertex {
                                pos: wash_rect.left_bottom(),
                                uv: egui::epaint::WHITE_UV,
                                color: bot_tint,
                            });
                            wash.add_triangle(0, 1, 2);
                            wash.add_triangle(0, 2, 3);
                            body_painter.add(egui::Shape::mesh(wash));
                        }
                        if draw_fx_box {
                            body_painter.rect_stroke(
                                fx_rect,
                                CornerRadius::same(2),
                                Stroke::new(1.0_f32, fx_box_border),
                                StrokeKind::Inside,
                            );
                        }
                        body_painter.text(
                            fx_center,
                            Align2::CENTER_CENTER,
                            sym.to_string(),
                            FontId::monospace(small_font),
                            if draw_fx_box { fx_box_letter } else { fx_color },
                        );
                        if let Some(ext_col) = ext_accent {
                            let inset = if draw_fx_box { 1.0 } else { 0.0 };
                            let pip = (4.5 * zoom).clamp(3.5, 5.5);
                            let r = fx_rect.right() - inset;
                            let t = fx_rect.top() + inset;
                            let mut tri = egui::Mesh::default();
                            tri.vertices.push(egui::epaint::Vertex {
                                pos: Pos2::new(r - pip, t),
                                uv: egui::epaint::WHITE_UV,
                                color: ext_col,
                            });
                            tri.vertices.push(egui::epaint::Vertex {
                                pos: Pos2::new(r, t),
                                uv: egui::epaint::WHITE_UV,
                                color: ext_col,
                            });
                            tri.vertices.push(egui::epaint::Vertex {
                                pos: Pos2::new(r, t + pip),
                                uv: egui::epaint::WHITE_UV,
                                color: ext_col,
                            });
                            tri.add_triangle(0, 1, 2);
                            body_painter.add(egui::Shape::mesh(tri));
                        }

                        if tl.expand_t > 0.5 {
                            let mut tip_lines: Vec<String> =
                                base_effs.iter().map(|e| e.describe()).collect();
                            if ext_count > 0 {
                                tip_lines.extend(tr.ext_event_descriptions_at(sp_idx, plain_anchor));
                            }
                            let tip = tip_lines.join("\n");
                            ui.interact(
                                fx_rect.expand(3.0),
                                egui::Id::new(("fx_tip", tl.track_idx, sp_idx)),
                                egui::Sense::hover(),
                            )
                            .on_hover_text(tip);
                        }
                    }
                }
            }

            // Sticky track header: Mute + Solo + HideText + Collapse icons | Track N · Title · Ch · Vol
            let hdr_left = (clip.left() + gutter_w + 6.0 * zoom).max(grid_origin_x + 4.0);
            let hdr_y = origin.y + tl.y_top + track_header_h * 0.5;
            let ch_zero = ch_map.get(tl.track_idx).copied().unwrap_or(0);
            let ch_disp = ch_zero + 1;
            let instr_emoji = track_instrument_emoji(tr, ch_zero == 9);
            let eff_title = tr.effective_title_at(active_plain, ch_zero == 9);
            let sub_suffix = tr
                .ext_subtitle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            let capo_suffix = tr
                .capo
                .filter(|&c| c > 0)
                .map(|c| format!(" · Capo {c}"))
                .unwrap_or_default();
            let ext_track_rgb = tr
                .effective_color_at(active_plain)
                .and_then(parse_hex_rgb)
                .map(|[r, g, b]| Color32::from_rgb(r, g, b));
            let hdr_text = format!(
                "{} Track {} · {}{} · Ch {} · Vol {}{}{}{}",
                instr_emoji,
                tl.track_idx + 1,
                eff_title,
                sub_suffix,
                ch_disp,
                tr.volume,
                capo_suffix,
                if tr.ui_muted { " [MUTED]" } else { "" },
                if tr.ui_solo { " [SOLO]" } else { "" },
            );
            let hdr_color = if is_active_track {
                accent_color
            } else {
                ThemeColors::ca(colors.tuning_text, 175)
            };
            let hdr_galley = painter.layout_no_wrap(hdr_text, FontId::proportional(small_font), hdr_color);

            let btn_w = 16.0 * zoom;
            let btn_h = 13.5 * zoom;
            let btn_gap = 3.0 * zoom;
            let div_gap = 5.0 * zoom;
            let m_rect = Rect::from_center_size(Pos2::new(hdr_left + btn_w * 0.5, hdr_y), Vec2::new(btn_w, btn_h));
            let s_rect = Rect::from_center_size(
                Pos2::new(m_rect.right() + btn_gap + btn_w * 0.5, hdr_y),
                Vec2::new(btn_w, btn_h),
            );
            let t_rect = Rect::from_center_size(
                Pos2::new(s_rect.right() + btn_gap + btn_w * 0.5, hdr_y),
                Vec2::new(btn_w, btn_h),
            );
            let e_rect = Rect::from_center_size(
                Pos2::new(t_rect.right() + btn_gap + btn_w * 0.5, hdr_y),
                Vec2::new(btn_w, btn_h),
            );
            let div_x = e_rect.right() + div_gap;
            let text_x = div_x + div_gap;

            let hdr_bg = Rect::from_min_max(
                Pos2::new(hdr_left - 4.0 * zoom, origin.y + tl.y_top),
                Pos2::new(text_x + hdr_galley.size().x + 6.0 * zoom, origin.y + tl.y_top + track_header_h),
            );
            painter.rect_filled(hdr_bg, CornerRadius::ZERO, bg_color);
            if let Some(tr_rgb) = ext_track_rgb {
                let x_left = hdr_bg.left();
                let y_top = hdr_bg.top() + 1.0;
                let y_bot = hdr_bg.bottom() - 1.0;
                let bar_w = (2.5 * zoom).max(2.0);
                let line_h = (1.75 * zoom).max(1.5);
                let line_top = (y_bot - line_h).max(y_top);
                let x_mid = text_x + hdr_galley.size().x * 0.35;
                let x_end = text_x + hdr_galley.size().x + 4.0 * zoom;
                let solid = Color32::from_rgba_unmultiplied(tr_rgb.r(), tr_rgb.g(), tr_rgb.b(), 245);
                let v_top = Color32::from_rgba_unmultiplied(tr_rgb.r(), tr_rgb.g(), tr_rgb.b(), 24);
                let h_mid = Color32::from_rgba_unmultiplied(tr_rgb.r(), tr_rgb.g(), tr_rgb.b(), 215);
                let h_end = Color32::from_rgba_unmultiplied(tr_rgb.r(), tr_rgb.g(), tr_rgb.b(), 0);

                // Vertical left bar fading gently upward from the bottom-left corner
                let mut v_mesh = egui::Mesh::default();
                v_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left, y_top),
                    uv: egui::epaint::WHITE_UV,
                    color: v_top,
                });
                v_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left + bar_w, y_top),
                    uv: egui::epaint::WHITE_UV,
                    color: v_top,
                });
                v_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left + bar_w, line_top),
                    uv: egui::epaint::WHITE_UV,
                    color: solid,
                });
                v_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left, line_top),
                    uv: egui::epaint::WHITE_UV,
                    color: solid,
                });
                v_mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                painter.add(egui::Shape::mesh(v_mesh));

                // Connected horizontal underline spanning icons + text, fading smoothly to transparent
                let mut h_mesh = egui::Mesh::default();
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left, line_top),
                    uv: egui::epaint::WHITE_UV,
                    color: solid,
                });
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_left, y_bot),
                    uv: egui::epaint::WHITE_UV,
                    color: solid,
                });
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_mid, line_top),
                    uv: egui::epaint::WHITE_UV,
                    color: h_mid,
                });
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_mid, y_bot),
                    uv: egui::epaint::WHITE_UV,
                    color: h_mid,
                });
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_end, line_top),
                    uv: egui::epaint::WHITE_UV,
                    color: h_end,
                });
                h_mesh.vertices.push(egui::epaint::Vertex {
                    pos: Pos2::new(x_end, y_bot),
                    uv: egui::epaint::WHITE_UV,
                    color: h_end,
                });
                h_mesh
                    .indices
                    .extend_from_slice(&[0, 2, 3, 0, 3, 1, 2, 4, 5, 2, 5, 3]);
                painter.add(egui::Shape::mesh(h_mesh));
            }

            let m_bg = if tr.ui_muted {
                [185, 65, 65]
            } else {
                colors.chrome_surface
            };
            painter.rect_filled(m_rect, CornerRadius::same(2), ThemeColors::c(m_bg));
            painter.text(
                m_rect.center(),
                Align2::CENTER_CENTER,
                icon::SPEAKER_SLASH,
                FontId::proportional((small_font * 1.05).max(9.0)),
                if tr.ui_muted { Color32::WHITE } else { chrome_fg },
            );

            let s_bg = if tr.ui_solo {
                [200, 145, 35]
            } else {
                colors.chrome_surface
            };
            painter.rect_filled(s_rect, CornerRadius::same(2), ThemeColors::c(s_bg));
            painter.text(
                s_rect.center(),
                Align2::CENTER_CENTER,
                icon::HEADPHONES,
                FontId::proportional((small_font * 1.05).max(9.0)),
                if tr.ui_solo { Color32::WHITE } else { chrome_fg },
            );

            let has_text_lines = tr.show_top_line_text || tr.show_bottom_line_text;
            let (t_bg, t_fg, t_icon) = if !has_text_lines {
                (
                    ThemeColors::ca(colors.chrome_surface, 105),
                    ThemeColors::contrast_fg_muted(colors.chrome_surface).linear_multiply(0.45),
                    icon::TEXT_T,
                )
            } else if tr.ui_hide_text {
                (
                    accent_color,
                    Color32::WHITE,
                    icon::TEXT_T_SLASH,
                )
            } else {
                (
                    chrome_surface,
                    chrome_fg,
                    icon::TEXT_T,
                )
            };
            painter.rect_filled(t_rect, CornerRadius::same(2), t_bg);
            painter.text(
                t_rect.center(),
                Align2::CENTER_CENTER,
                t_icon,
                FontId::proportional((small_font * 1.05).max(9.0)),
                t_fg,
            );

            let (e_bg, e_fg, e_icon) = if tr.ui_collapsed {
                (accent_color, Color32::WHITE, icon::EYE_SLASH)
            } else {
                (chrome_surface, chrome_fg, icon::EYE)
            };
            painter.rect_filled(e_rect, CornerRadius::same(2), e_bg);
            painter.text(
                e_rect.center(),
                Align2::CENTER_CENTER,
                e_icon,
                FontId::proportional((small_font * 1.05).max(9.0)),
                e_fg,
            );

            painter.line_segment(
                [
                    Pos2::new(div_x, hdr_y - 5.5 * zoom),
                    Pos2::new(div_x, hdr_y + 5.5 * zoom),
                ],
                Stroke::new(1.0_f32, chrome_border),
            );

            painter.galley(
                Pos2::new(text_x, hdr_y - hdr_galley.size().y * 0.5),
                hdr_galley,
                hdr_color,
            );

            if hdr_y >= clip.top() + ruler_h && hdr_y <= clip.bottom() {
                if let Some(hp) = hover_pos {
                    if hp.x >= clip.left() + gutter_w {
                        if m_rect.expand(1.5).contains(hp) {
                            hovered_note_tip = Some((
                                m_rect,
                                if tr.ui_muted {
                                    "Unmute Track".to_string()
                                } else {
                                    "Mute Track".to_string()
                                },
                            ));
                        } else if s_rect.expand(1.5).contains(hp) {
                            hovered_note_tip = Some((
                                s_rect,
                                if tr.ui_solo {
                                    "Unsolo Track".to_string()
                                } else {
                                    "Solo Track".to_string()
                                },
                            ));
                        } else if t_rect.expand(1.5).contains(hp) {
                            hovered_note_tip = Some((
                                t_rect,
                                if !has_text_lines {
                                    "No text lines on this track".to_string()
                                } else if tr.ui_hide_text {
                                    "Show Text Lines".to_string()
                                } else {
                                    "Hide Text Lines".to_string()
                                },
                            ));
                        } else if e_rect.expand(1.5).contains(hp) {
                            hovered_note_tip = Some((
                                e_rect,
                                if tr.ui_collapsed {
                                    "Expand Track".to_string()
                                } else {
                                    "Collapse Track".to_string()
                                },
                            ));
                        }
                    }
                }
                if let Some(p) = pointer_click {
                    if p.x >= clip.left() + gutter_w && p.y >= clip.top() + ruler_h {
                        if m_rect.expand(2.0).contains(p) {
                            toggle_mute = Some(tl.track_idx);
                            clicked_header_btn = true;
                        } else if s_rect.expand(2.0).contains(p) {
                            toggle_solo = Some(tl.track_idx);
                            clicked_header_btn = true;
                        } else if t_rect.expand(2.0).contains(p) {
                            if has_text_lines {
                                toggle_hide_text = Some(tl.track_idx);
                            }
                            clicked_header_btn = true;
                        } else if e_rect.expand(2.0).contains(p) {
                            toggle_collapse = Some(tl.track_idx);
                            clicked_header_btn = true;
                        }
                    }
                }
                if let Some(p) = secondary_click_pos {
                    if p.x >= clip.left() + gutter_w && p.y >= clip.top() + ruler_h {
                        if t_rect.expand(2.0).contains(p) {
                            sec_header_btn = Some(HeaderBtnContext::TextLines(tl.track_idx));
                        } else if e_rect.expand(2.0).contains(p) {
                            sec_header_btn = Some(HeaderBtnContext::Collapse(tl.track_idx));
                        }
                    }
                }
            }
        }

        if let Some(ti) = toggle_mute {
            if let Some(tr) = editor.song.tracks.get_mut(ti) {
                tr.ui_muted = !tr.ui_muted;
                action = CanvasAction::SyncTrackMix;
            }
        }
        if let Some(ti) = toggle_solo {
            if let Some(tr) = editor.song.tracks.get_mut(ti) {
                tr.ui_solo = !tr.ui_solo;
                action = CanvasAction::SyncTrackMix;
            }
        }
        if let Some(ti) = toggle_hide_text {
            if let Some(tr) = editor.song.tracks.get_mut(ti) {
                if tr.show_top_line_text || tr.show_bottom_line_text {
                    tr.ui_hide_text = !tr.ui_hide_text;
                }
            }
            editor.clamp_cursor();
        }
        if let Some(ti) = toggle_collapse {
            if let Some(tr) = editor.song.tracks.get_mut(ti) {
                tr.ui_collapsed = !tr.ui_collapsed;
            }
        }

        // 3. Editing Cursor Box
        let show_cursor = !(playback.is_playing && options.hide_cursor_while_playing);
        let mut cursor_ruler_x: Option<f32> = None;
        if let Some(tl) = layouts.get(editor.cursor.track_idx) {
            if let Some(tr) = editor.song.tracks.get(editor.cursor.track_idx) {
                if let Some(sp_l) = tl.spaces.get(editor.cursor.space_idx) {
                    let cx = grid_origin_x + sp_l.x + sp_l.w * 0.5;
                    cursor_ruler_x = Some(cx);
                    if show_cursor && tl.expand_t > 0.5 {
                        let cy = if editor.cursor.visual_string == -1 {
                            tl.top_text_y.map(|y| origin.y + y)
                        } else if editor.cursor.visual_string == tr.string_count as isize {
                            tl.bottom_text_y.map(|y| origin.y + y)
                        } else {
                            tl.string_ys
                                .get(editor.cursor.visual_string.max(0) as usize)
                                .map(|y| origin.y + y)
                        };
                        if let Some(y) = cy {
                            let cw = (sp_l.w - 3.0 * zoom).max(12.0 * zoom);
                            let cursor_rect = Rect::from_center_size(
                                Pos2::new(cx, y),
                                Vec2::new(cw, row_h),
                            );
                            painter.rect_filled(
                                cursor_rect,
                                CornerRadius::same(2),
                                ThemeColors::ca(colors.accent, 44),
                            );
                            painter.rect_stroke(
                                cursor_rect,
                                CornerRadius::same(2),
                                Stroke::new(1.5_f32, accent_color),
                                StrokeKind::Inside,
                            );
                        }
                    }
                }
            }
        }

        // 4. Sticky Top Bar-Number Ruler with Active-Track ATR Shading & Ticks
        let ruler_rect = Rect::from_min_max(
            Pos2::new(clip.left(), clip.top()),
            Pos2::new(clip.right(), clip.top() + ruler_h),
        );
        painter.rect_filled(ruler_rect, CornerRadius::ZERO, chrome_surface);

        // Shade ATR regions belonging to the currently selected track
        if let (Some(active_tr), Some(active_tl)) = (
            editor.song.tracks.get(editor.cursor.track_idx),
            layouts.get(editor.cursor.track_idx),
        ) {
            let surface_lum = colors.chrome_surface[0] as u16
                + colors.chrome_surface[1] as u16
                + colors.chrome_surface[2] as u16;
            let atr_shade = if surface_lum > 384 {
                Color32::from_rgba_unmultiplied(0, 0, 0, 36)
            } else {
                Color32::from_rgba_unmultiplied(
                    accent_color.r(),
                    accent_color.g(),
                    accent_color.b(),
                    38,
                )
            };

            let mut idx = 0usize;
            while idx < active_tr.spaces.len() {
                if active_tr.spaces[idx].atr.is_some_and(|a| !a.is_normal()) {
                    let start_idx = idx;
                    while idx + 1 < active_tr.spaces.len()
                        && active_tr.spaces[idx + 1].atr.is_some_and(|a| !a.is_normal())
                    {
                        idx += 1;
                    }
                    let end_idx = idx;
                    if let (Some(s_l), Some(e_l)) = (
                        active_tl.spaces.get(start_idx),
                        active_tl.spaces.get(end_idx),
                    ) {
                        let x0 = (grid_origin_x + s_l.x).max(clip.left() + gutter_w);
                        let x1 = (grid_origin_x + e_l.x + e_l.w).min(clip.right());
                        if x1 > x0 {
                            let band_rect = Rect::from_min_max(
                                Pos2::new(x0, ruler_rect.top()),
                                Pos2::new(x1, ruler_rect.bottom()),
                            );
                            painter.rect_filled(band_rect, CornerRadius::ZERO, atr_shade);
                        }
                    }
                }
                idx += 1;
            }
        }

        painter.line_segment(
            [
                Pos2::new(clip.left(), ruler_rect.bottom()),
                Pos2::new(clip.right(), ruler_rect.bottom()),
            ],
            Stroke::new(1.0_f32, chrome_border),
        );

        // Bar lines & bar numbers (song-wide)
        for (b_idx, &bar_plain) in bars.iter().enumerate() {
            if bar_plain + 1 < vis_start_col || bar_plain > vis_end_col + 1 {
                continue;
            }
            let col_x = grid_origin_x + time_grid.plain_col_x(bar_plain);
            if col_x < clip.left() + gutter_w - 2.0 || col_x > clip.right() + 2.0 {
                continue;
            }
            painter.line_segment(
                [
                    Pos2::new(col_x, ruler_rect.top() + 3.0),
                    Pos2::new(col_x, ruler_rect.bottom()),
                ],
                Stroke::new(1.3_f32, bar_color),
            );
            if bar_plain < editor.song.plain_space_count {
                painter.text(
                    Pos2::new(col_x + 4.0, ruler_rect.top() + ruler_h * 0.36),
                    Align2::LEFT_CENTER,
                    format!("{}", b_idx + 1),
                    FontId::monospace(small_font),
                    ThemeColors::ca(colors.tuning_text, 220),
                );
            }
        }

        // Extended Format section markers along the top ruler
        for sec in &editor.song.sections {
            if sec.space > editor.song.plain_space_count {
                continue;
            }
            let sec_x = grid_origin_x + time_grid.plain_col_x(sec.space);
            if sec_x < clip.left() + gutter_w - 4.0 || sec_x > clip.right() + 4.0 {
                continue;
            }
            let sec_col = sec
                .color
                .as_deref()
                .and_then(parse_hex_rgb)
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(accent_color);
            let at_bar = editor.song.bar_lines.contains_key(&sec.space);
            let label_x = if at_bar {
                sec_x + 22.0 * zoom
            } else {
                sec_x + 4.0 * zoom
            };
            let sec_galley = painter.layout_no_wrap(
                sec.name.clone(),
                FontId::proportional((small_font * 0.92).max(8.5)),
                sec_col,
            );
            let flag_rect = Rect::from_min_max(
                Pos2::new(label_x - 3.0, ruler_rect.top() + 2.0),
                Pos2::new(label_x + sec_galley.size().x + 3.0, ruler_rect.top() + ruler_h * 0.62),
            );
            painter.rect_filled(
                flag_rect,
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(sec_col.r(), sec_col.g(), sec_col.b(), 34),
            );
            painter.line_segment(
                [
                    Pos2::new(flag_rect.left(), flag_rect.top()),
                    Pos2::new(flag_rect.right(), flag_rect.top()),
                ],
                Stroke::new(2.0_f32, sec_col),
            );
            painter.line_segment(
                [
                    Pos2::new(sec_x, ruler_rect.top()),
                    Pos2::new(sec_x, ruler_rect.bottom()),
                ],
                Stroke::new(1.2_f32, sec_col),
            );
            painter.galley(
                Pos2::new(label_x, flag_rect.center().y - sec_galley.size().y * 0.5),
                sec_galley,
                sec_col,
            );
        }

        // Subdivision ticks driven by the active track's spaces (including ATR notches)
        if let (Some(active_tr), Some(active_tl)) = (
            editor.song.tracks.get(editor.cursor.track_idx),
            layouts.get(editor.cursor.track_idx),
        ) {
            for (sp_idx, sp_l) in active_tl.spaces.iter().enumerate() {
                if sp_l.x + sp_l.w < vis_min_x || sp_l.x > vis_max_x {
                    continue;
                }
                let tick_x = grid_origin_x + sp_l.x + sp_l.w * 0.5;
                if tick_x < clip.left() + gutter_w - 2.0 || tick_x > clip.right() + 2.0 {
                    continue;
                }
                let Some(space) = active_tr.spaces.get(sp_idx) else { continue };
                let is_atr = space.atr.is_some_and(|a| !a.is_normal());
                let cur_plain_floor = (sp_l.plain_start + 1e-6).floor() as usize;
                let bar_start = bars
                    .iter()
                    .copied()
                    .rfind(|&b| b <= cur_plain_floor)
                    .unwrap_or(0);
                let rel_bar = sp_l.plain_start - bar_start as f64;
                let is_bar_start =
                    rel_bar.abs() < 1e-4 && editor.song.bar_lines.contains_key(&bar_start);
                if is_bar_start {
                    continue;
                }

                let is_beat = ((rel_bar / 4.0) - (rel_bar / 4.0).round()).abs() < 1e-4;
                let is_eighth = ((rel_bar / 2.0) - (rel_bar / 2.0).round()).abs() < 1e-4;

                let (tick_h, tick_color) = if is_beat {
                    (ruler_h * 0.54, ThemeColors::ca(colors.tuning_text, 165))
                } else if is_eighth {
                    (ruler_h * 0.34, ThemeColors::ca(colors.tuning_text, 105))
                } else if is_atr {
                    (ruler_h * 0.22, ThemeColors::ca(colors.tuning_text, 100))
                } else {
                    (ruler_h * 0.19, ThemeColors::ca(colors.tuning_text, 65))
                };

                painter.line_segment(
                    [
                        Pos2::new(tick_x, ruler_rect.bottom() - tick_h),
                        Pos2::new(tick_x, ruler_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, tick_color),
                );
            }
        }

        if let Some(cx) = cursor_ruler_x {
            if cx >= clip.left() + gutter_w {
                painter.line_segment(
                    [
                        Pos2::new(cx, ruler_rect.top()),
                        Pos2::new(cx, ruler_rect.bottom()),
                    ],
                    Stroke::new(2.5_f32, accent_color),
                );
            }
        }
        if playback.is_playing && options.display_moving_bar_during_playback {
            let p_plain = playback.current_plain_space;
            let px = grid_origin_x
                + time_grid.plain_col_x(p_plain)
                + time_grid.plain_col_w(p_plain) * 0.5;
            if px >= clip.left() + gutter_w && px <= clip.right() {
                let bar_start = bars
                    .iter()
                    .copied()
                    .rfind(|&b| b <= p_plain)
                    .unwrap_or(0);
                let rel_bar = p_plain.saturating_sub(bar_start);
                let mark_h = if rel_bar == 0 && editor.song.bar_lines.contains_key(&bar_start) {
                    (ruler_h - 3.0).max(1.0)
                } else if rel_bar % 4 == 0 {
                    ruler_h * 0.54
                } else if rel_bar % 2 == 0 {
                    ruler_h * 0.34
                } else {
                    ruler_h * 0.19
                };
                painter.line_segment(
                    [
                        Pos2::new(px, ruler_rect.bottom() - mark_h),
                        Pos2::new(px, ruler_rect.bottom()),
                    ],
                    Stroke::new(2.5_f32, playhead_color),
                );
            }
        }

        // 5. Sticky Left Tuning Gutter
        let gutter_x = if options.always_keep_tuning_visible {
            clip.left()
        } else {
            origin.x
        };
        let gutter_rect = Rect::from_min_max(
            Pos2::new(gutter_x, clip.top() + ruler_h),
            Pos2::new(gutter_x + gutter_w, clip.bottom()),
        );
        let mut select_track_click: Option<usize> = None;

        if clip.intersects(gutter_rect) {
            painter.rect_filled(gutter_rect, CornerRadius::ZERO, bg_color);
            painter.line_segment(
                [
                    Pos2::new(gutter_rect.right(), gutter_rect.top()),
                    Pos2::new(gutter_rect.right(), gutter_rect.bottom()),
                ],
                Stroke::new(1.2_f32, bar_color),
            );

            for tl in &layouts {
                let Some(tr) = editor.song.tracks.get(tl.track_idx) else { continue };
                let is_active = tl.track_idx == editor.cursor.track_idx;
                if is_active {
                    let stripe = Rect::from_min_max(
                        Pos2::new(gutter_x, (origin.y + tl.y_top).max(ruler_rect.bottom())),
                        Pos2::new(gutter_x + 3.0, (origin.y + tl.y_bottom).min(clip.bottom())),
                    );
                    if stripe.height() > 0.0 {
                        painter.rect_filled(stripe, CornerRadius::ZERO, accent_color);
                    }
                }

                if let Some(p) = pointer_click {
                    if p.x <= gutter_rect.right()
                        && p.y >= (origin.y + tl.y_top).max(ruler_rect.bottom())
                        && p.y <= origin.y + tl.y_bottom
                    {
                        select_track_click = Some(tl.track_idx);
                        clicked_header_btn = true;
                    }
                }

                if tl.expand_t > 0.01 {
                    let gutter_body_clip = gutter_rect.intersect(Rect::from_min_max(
                        Pos2::new(gutter_x, origin.y + tl.y_top + track_header_h),
                        Pos2::new(gutter_rect.right(), origin.y + tl.y_bottom),
                    ));
                    let gutter_painter = if tl.expand_t < 0.999 {
                        painter.with_clip_rect(gutter_body_clip)
                    } else {
                        painter.clone()
                    };
                    for vs in 0..(tr.string_count as usize) {
                        let sy = origin.y + tl.string_ys[vs];
                        if sy < ruler_rect.bottom() || sy > clip.bottom() {
                            continue;
                        }
                        let ls = EditorState::visual_to_logical(tr, vs as isize);
                        let lbl = tr.string_label(ls);
                        gutter_painter.text(
                            Pos2::new(gutter_x + gutter_w * 0.5, sy),
                            Align2::CENTER_CENTER,
                            lbl,
                            FontId::monospace(normal_font),
                            tuning_color,
                        );
                    }
                }
            }

            // Corner box (top-left of ruler over gutter)
            let corner_rect = Rect::from_min_size(clip.left_top(), Vec2::new(gutter_w, ruler_h));
            painter.rect_filled(corner_rect, CornerRadius::ZERO, chrome_surface);
            painter.line_segment(
                [corner_rect.right_top(), corner_rect.right_bottom()],
                Stroke::new(1.0_f32, chrome_border),
            );
            painter.line_segment(
                [corner_rect.left_bottom(), corner_rect.right_bottom()],
                Stroke::new(1.0_f32, chrome_border),
            );
        }

        if let Some(ti) = select_track_click {
            editor.set_cursor(ti, editor.cursor.space_idx, 0);
        }

        // Ruler hover cursor & click-to-seek during playback
        let in_ruler = |p: Pos2| {
            p.y >= ruler_rect.top() && p.y <= ruler_rect.bottom() && p.x >= gutter_rect.right()
        };
        if playback.is_playing {
            if hover_pos.is_some_and(in_ruler) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if let Some(p) = pointer_click {
                if in_ruler(p) {
                    let rel_x = (p.x - grid_origin_x).max(0.0);
                    let max_plain = editor.song.plain_space_count.saturating_sub(1);
                    let target_plain = time_grid
                        .plain_x
                        .partition_point(|&x| x <= rel_x)
                        .saturating_sub(1)
                        .min(max_plain);
                    action = CanvasAction::SeekPlayback(target_plain);
                }
            }
        }

        if let Some((h_rect, tip)) = hovered_note_tip.take() {
            ui.interact(
                h_rect.expand(2.0),
                egui::Id::new("note_hover_tip"),
                egui::Sense::hover(),
            )
            .on_hover_text(tip);
        }

        // Track right-click detection for context menu (preserves existing selection if right-clicked inside)
        if response.secondary_clicked() {
            scroll.context_header_btn = sec_header_btn;
            if let Some(btn_ctx) = sec_header_btn {
                let ti = match btn_ctx {
                    HeaderBtnContext::TextLines(i) | HeaderBtnContext::Collapse(i) => i,
                };
                secondary_click_track = Some(ti);
            } else if let Some(pos) = response.interact_pointer_pos() {
                if pos.y > ruler_rect.bottom() {
                    let rel_y = pos.y - origin.y;
                    if let Some(tl) = layouts.iter().find(|tl| rel_y >= tl.y_top && rel_y <= tl.y_bottom) {
                        secondary_click_track = Some(tl.track_idx);
                        if let Some((_, sp, vs)) = hit_test_grid(
                            pos,
                            &editor.song,
                            &layouts,
                            origin,
                            grid_origin_x,
                            track_header_h,
                            row_h,
                            gutter_rect.right(),
                        ) {
                            let inside_sel = editor.selection.is_some_and(|sel| {
                                sp >= sel.start_space
                                    && sp <= sel.end_space
                                    && (editor.select_all_tracks || tl.track_idx == sel.track_idx)
                            });
                            if !inside_sel {
                                editor.selection = None;
                                editor.selection_anchor = None;
                                editor.select_all_tracks = false;
                                if vs >= -1 {
                                    editor.set_cursor(tl.track_idx, sp, vs);
                                }
                            }
                        } else if let Some((sp, _)) = hit_test_drag(
                            pos,
                            tl.track_idx,
                            &layouts,
                            origin,
                            grid_origin_x,
                            gutter_rect.right(),
                        ) {
                            let inside_sel = editor.selection.is_some_and(|sel| {
                                sp >= sel.start_space
                                    && sp <= sel.end_space
                                    && (editor.select_all_tracks || tl.track_idx == sel.track_idx)
                            });
                            if !inside_sel {
                                editor.selection = None;
                                editor.selection_anchor = None;
                                editor.select_all_tracks = false;
                                editor.set_cursor(tl.track_idx, sp, 0);
                            }
                        } else if editor.selection.is_none() {
                            editor.set_cursor(tl.track_idx, editor.cursor.space_idx, 0);
                        }
                    }
                }
            }
        }

        if let Some(ti) = secondary_click_track {
            scroll.context_track_idx = Some(ti);
        }

        let ctx_ti = scroll.context_track_idx.unwrap_or(editor.cursor.track_idx);
        let ctx_ch = ch_map.get(ctx_ti).copied().unwrap_or(0);
        response.context_menu(|ui| {
            match scroll.context_header_btn {
                Some(HeaderBtnContext::TextLines(btn_ti)) => {
                    let any_has_text = editor
                        .song
                        .tracks
                        .iter()
                        .any(|tr| tr.show_top_line_text || tr.show_bottom_line_text);
                    let any_visible = editor
                        .song
                        .tracks
                        .iter()
                        .any(|tr| (tr.show_top_line_text || tr.show_bottom_line_text) && !tr.ui_hide_text);
                    let any_hidden = editor
                        .song
                        .tracks
                        .iter()
                        .any(|tr| (tr.show_top_line_text || tr.show_bottom_line_text) && tr.ui_hide_text);
                    let ch = ch_map.get(btn_ti).copied().unwrap_or(0);
                    if let Some(tr) = editor.song.tracks.get(btn_ti) {
                        let em = track_instrument_emoji(tr, ch == 9);
                        let has_txt = tr.show_top_line_text || tr.show_bottom_line_text;
                        let is_hidden = tr.ui_hide_text;
                        ui.label(egui::RichText::new(format!("{em} Track {} — Text Lines", btn_ti + 1)).strong());
                        ui.separator();
                        if ui
                            .add_enabled(
                                has_txt,
                                egui::Button::new(if is_hidden {
                                    "Show Track Text Lines"
                                } else {
                                    "Hide Track Text Lines"
                                }),
                            )
                            .clicked()
                        {
                            if let Some(t) = editor.song.tracks.get_mut(btn_ti) {
                                t.ui_hide_text = !t.ui_hide_text;
                            }
                            editor.clamp_cursor();
                            ui.close_menu();
                        }
                        ui.separator();
                    }
                    if ui
                        .add_enabled(
                            any_has_text && any_visible,
                            egui::Button::new("Hide All Track Text Lines"),
                        )
                        .clicked()
                    {
                        for tr in &mut editor.song.tracks {
                            tr.ui_hide_text = true;
                        }
                        editor.clamp_cursor();
                        ui.close_menu();
                    }
                    if ui
                        .add_enabled(
                            any_has_text && any_hidden,
                            egui::Button::new("Show All Track Text Lines"),
                        )
                        .clicked()
                    {
                        for tr in &mut editor.song.tracks {
                            tr.ui_hide_text = false;
                        }
                        editor.clamp_cursor();
                        ui.close_menu();
                    }
                }
                Some(HeaderBtnContext::Collapse(btn_ti)) => {
                    let ch = ch_map.get(btn_ti).copied().unwrap_or(0);
                    let track_count = editor.song.tracks.len();
                    let any_collapsed = editor.song.tracks.iter().any(|tr| tr.ui_collapsed);
                    if let Some(tr) = editor.song.tracks.get(btn_ti) {
                        let em = track_instrument_emoji(tr, ch == 9);
                        let is_col = tr.ui_collapsed;
                        ui.label(egui::RichText::new(format!("{em} Track {} — Visibility", btn_ti + 1)).strong());
                        ui.separator();
                        if ui
                            .button(if is_col { "Expand Track" } else { "Collapse Track" })
                            .clicked()
                        {
                            if let Some(t) = editor.song.tracks.get_mut(btn_ti) {
                                t.ui_collapsed = !t.ui_collapsed;
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                track_count > 1,
                                egui::Button::new("Collapse all other tracks"),
                            )
                            .clicked()
                        {
                            for (idx, t) in editor.song.tracks.iter_mut().enumerate() {
                                t.ui_collapsed = idx != btn_ti;
                            }
                            if editor.cursor.track_idx != btn_ti {
                                editor.set_cursor(btn_ti, editor.cursor.space_idx, 0);
                            }
                            ui.close_menu();
                        }
                        if any_collapsed && ui.button("Expand All Tracks").clicked() {
                            for t in &mut editor.song.tracks {
                                t.ui_collapsed = false;
                            }
                            ui.close_menu();
                        }
                    }
                }
                None => {
                    let track_state = editor.song.tracks.get(ctx_ti).map(|tr| {
                        (
                            tr.ui_muted,
                            tr.ui_solo,
                            tr.ui_hide_text,
                            tr.ui_collapsed,
                            tr.show_top_line_text || tr.show_bottom_line_text,
                            track_instrument_emoji(tr, ctx_ch == 9),
                        )
                    });
                    if let Some((is_muted, is_solo, hide_text, collapsed, has_text, emoji)) = track_state {
                        ui.label(egui::RichText::new(format!("{emoji} Track {}", ctx_ti + 1)).strong());
                        ui.separator();
                        if let Some(sel) = editor.selection {
                            let sel_len = sel.end_space.saturating_sub(sel.start_space) + 1;
                            if ui
                                .add_enabled(
                                    sel_len >= 3,
                                    egui::Button::new("Fade/Slide Effect..."),
                                )
                                .on_disabled_hover_text("Select at least 3 spaces to create a Fade/Slide effect")
                                .clicked()
                            {
                                action = CanvasAction::OpenFadeSlide;
                                ui.close_menu();
                            }
                            ui.menu_button("Clear...", |ui| {
                                let fx_choices: &[(&str, &[u16])] = &[
                                    ("Volume", &[track_fx::VOLUME]),
                                    ("Pan", &[track_fx::PAN]),
                                    ("Modulation", &[track_fx::MODULATION]),
                                    ("Reverb", &[track_fx::REVERB]),
                                    ("Chorus", &[track_fx::CHORUS]),
                                    ("Pitch Bend", &[track_fx::PITCH_BEND]),
                                    ("Tempo", &[track_fx::TEMPO]),
                                    ("Instrument", &[track_fx::INSTRUMENT]),
                                    ("Strokes (U/D)", &[track_fx::STROKE_UP, track_fx::STROKE_DOWN]),
                                ];
                                for &(lbl, ids) in fx_choices {
                                    if ui.button(lbl).clicked() {
                                        editor.clear_specific_track_effects_in_selection(ids, lbl);
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                ui.weak(if cfg!(target_os = "macos") { "Extended" } else { "Rabit Extended" });
                                let ext_fx_choices: &[(&str, &[u16])] = &[
                                    ("Track Volume (CC7)", &[track_fx::EXT_CC7]),
                                    ("Expression (CC11)", &[track_fx::EXT_CC11]),
                                    ("Delay", &[track_fx::EXT_DELAY]),
                                    ("Track Title Changes", &[track_fx::EXT_TITLE]),
                                    ("Track Color Changes", &[track_fx::EXT_COLOR]),
                                ];
                                for &(lbl, ids) in ext_fx_choices {
                                    if ui.button(lbl).clicked() {
                                        editor.clear_specific_track_effects_in_selection(ids, lbl);
                                        ui.close_menu();
                                    }
                                }
                                if ui.button("All Extended Effects").clicked() {
                                    editor.clear_specific_track_effects_in_selection(
                                        &[
                                            track_fx::EXT_CC7,
                                            track_fx::EXT_CC11,
                                            track_fx::EXT_DELAY,
                                            track_fx::EXT_TITLE,
                                            track_fx::EXT_COLOR,
                                        ],
                                        "All Extended Effects",
                                    );
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("All Track Effects").clicked() {
                                    editor.clear_track_effects_at_cursor_or_selection();
                                    ui.close_menu();
                                }
                                if ui.button("Spaces & Notes (Space)").clicked() {
                                    editor.clear_at_cursor_or_selection(false);
                                    ui.close_menu();
                                }
                            });
                            ui.separator();
                        }
                        let show_modify_notes = editor.selection.is_some()
                            || editor.song.tracks.get(ctx_ti).is_some_and(|tr| {
                                let vs = editor.cursor.visual_string;
                                vs >= 0
                                    && vs < tr.string_count as isize
                                    && tr.spaces.get(editor.cursor.space_idx).is_some_and(|sp| {
                                        sp.notes[crate::editor::EditorState::visual_to_logical(tr, vs)] >= 0x80
                                    })
                            });
                        if show_modify_notes {
                            // macOS writes shortcuts with symbols.
                            let mac = cfg!(target_os = "macos");
                            let (up, down) = if mac { ("↑", "↓") } else { ("Up", "Down") };
                            let mod_lbl = if mac { "⌘" } else { "Ctrl+" };
                            let alt_lbl = if mac { "⌥" } else { "Alt+" };
                            let both_lbl = if mac { "⌥⌘" } else { "Ctrl+Alt+" };
                            ui.menu_button("Modify Notes...", |ui| {
                                if ui.button(format!("Move Note Up ({mod_lbl}{up})")).clicked() {
                                    editor.move_note_vertical(-1);
                                    ui.close_menu();
                                }
                                if ui.button(format!("Move Note Down ({mod_lbl}{down})")).clicked() {
                                    editor.move_note_vertical(1);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format!("Increment Note ({alt_lbl}{up})")).clicked() {
                                    editor.adjust_notes_semitones(1);
                                    ui.close_menu();
                                }
                                if ui.button(format!("Decrement Note ({alt_lbl}{down})")).clicked() {
                                    editor.adjust_notes_semitones(-1);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(format!("Transpose Note Up ({both_lbl}{up})")).clicked() {
                                    editor.adjust_notes_semitones(12);
                                    ui.close_menu();
                                }
                                if ui.button(format!("Transpose Note Down ({both_lbl}{down})")).clicked() {
                                    editor.adjust_notes_semitones(-12);
                                    ui.close_menu();
                                }
                            });
                            ui.separator();
                        }
                        if ui.button("Track Properties...").clicked() {
                            action = CanvasAction::OpenTrackProperties(ctx_ti);
                            ui.close_menu();
                        }
                        if ui.button("Track Effects at Cursor...").clicked() {
                            editor.set_cursor(ctx_ti, editor.cursor.space_idx, 0);
                            action = CanvasAction::OpenTrackEffects;
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui
                            .button(if is_muted { "Unmute Track" } else { "Mute Track" })
                            .clicked()
                        {
                            if let Some(tr) = editor.song.tracks.get_mut(ctx_ti) {
                                tr.ui_muted = !tr.ui_muted;
                                action = CanvasAction::SyncTrackMix;
                            }
                            ui.close_menu();
                        }
                        if ui
                            .button(if is_solo { "Unsolo Track" } else { "Solo Track" })
                            .clicked()
                        {
                            if let Some(tr) = editor.song.tracks.get_mut(ctx_ti) {
                                tr.ui_solo = !tr.ui_solo;
                                action = CanvasAction::SyncTrackMix;
                            }
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(
                                has_text,
                                egui::Button::new(if hide_text { "Show Text Lines" } else { "Hide Text Lines" }),
                            )
                            .clicked()
                        {
                            if let Some(tr) = editor.song.tracks.get_mut(ctx_ti) {
                                tr.ui_hide_text = !tr.ui_hide_text;
                            }
                            editor.clamp_cursor();
                            ui.close_menu();
                        }
                        if ui
                            .button(if collapsed { "Expand Track" } else { "Collapse Track" })
                            .clicked()
                        {
                            if let Some(tr) = editor.song.tracks.get_mut(ctx_ti) {
                                tr.ui_collapsed = !tr.ui_collapsed;
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Add Track...").clicked() {
                            action = CanvasAction::OpenAddTrack;
                            ui.close_menu();
                        }
                        let can_del = editor.song.tracks.len() > 1;
                        if ui
                            .add_enabled(can_del, egui::Button::new("Delete Track"))
                            .clicked()
                        {
                            editor.delete_track(ctx_ti);
                            ui.close_menu();
                        }
                    }
                }
            }
        });

        // 6. Grid Mouse Interaction (Click, Shift+Click, Drag Selection — double-click removed)
        if !ui.input(|i| i.pointer.primary_down()) {
            scroll.drag_selecting = false;
        }
        let is_in_window_resize_border = |pos: Pos2| -> bool {
            if ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
                return false;
            }
            let screen = ui.ctx().screen_rect();
            let edge = 6.0_f32;
            pos.x <= screen.left() + edge
                || pos.x >= screen.right() - edge
                || pos.y <= screen.top() + edge
                || pos.y >= screen.bottom() - edge
        };
        if !clicked_header_btn {
            if response.drag_started_by(egui::PointerButton::Primary) {
                scroll.drag_selecting = false;
                let start_pos = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| response.interact_pointer_pos());
                if let Some(pos) = start_pos {
                    if !is_in_window_resize_border(pos) && pos.y > ruler_rect.bottom() {
                        if let Some((ti, sp, vs)) = hit_test_grid(
                            pos,
                            &editor.song,
                            &layouts,
                            origin,
                            grid_origin_x,
                            track_header_h,
                            row_h,
                            gutter_rect.right(),
                        ) {
                            if vs >= -1 {
                                editor.begin_drag_selection(ti, sp, vs);
                                scroll.drag_selecting = true;
                                if let Some(cur_pos) = response.interact_pointer_pos() {
                                    if let Some((cur_sp, cross_track)) = hit_test_drag(
                                        cur_pos,
                                        ti,
                                        &layouts,
                                        origin,
                                        grid_origin_x,
                                        gutter_rect.right(),
                                    ) {
                                        editor.update_drag_selection(cur_sp, cross_track);
                                    }
                                }
                            }
                        }
                    }
                }
            } else if response.dragged_by(egui::PointerButton::Primary) && scroll.drag_selecting {
                let drag_pos = ui
                    .input(|i| i.pointer.latest_pos())
                    .or_else(|| response.interact_pointer_pos());
                if let Some(pos) = drag_pos {
                    if let Some((anchor_tr, _)) = editor.selection_anchor {
                        let vis_left = gutter_rect.right();
                        let vis_right = clip.right();
                        let vis_top = ruler_rect.bottom();
                        let vis_bottom = clip.bottom();
                        let edge_margin = (36.0 * zoom).clamp(24.0, 56.0);
                        let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);

                        let max_scroll_x = (total_w - clip.width()).max(0.0);
                        let max_scroll_y = (total_h - clip.height()).max(0.0);
                        let scroll_y = (clip.top() - origin.y).max(0.0);

                        let mut dx = 0.0_f32;
                        if pos.x > vis_right - edge_margin && scroll_x < max_scroll_x {
                            let over = (pos.x - (vis_right - edge_margin)).max(0.0);
                            dx = (160.0 + over * 10.0).min(1800.0) * dt;
                        } else if pos.x < vis_left + edge_margin && scroll_x > 0.0 {
                            let over = ((vis_left + edge_margin) - pos.x).max(0.0);
                            dx = -(160.0 + over * 10.0).min(1800.0) * dt;
                        }

                        let mut dy = 0.0_f32;
                        if pos.y > vis_bottom - edge_margin && scroll_y < max_scroll_y {
                            let over = (pos.y - (vis_bottom - edge_margin)).max(0.0);
                            dy = (140.0 + over * 8.0).min(1200.0) * dt;
                        } else if pos.y < vis_top + edge_margin && scroll_y > 0.0 {
                            let over = ((vis_top + edge_margin) - pos.y).max(0.0);
                            dy = -(140.0 + over * 8.0).min(1200.0) * dt;
                        }

                        if dx != 0.0 {
                            scroll.pending_scroll_x =
                                Some((scroll_x + dx).clamp(0.0, max_scroll_x));
                        }
                        if dy != 0.0 {
                            scroll.pending_scroll_y =
                                Some((scroll_y + dy).clamp(0.0, max_scroll_y));
                        }
                        if dx != 0.0 || dy != 0.0 {
                            ui.ctx().request_repaint();
                        }

                        let eff_pos = Pos2::new(pos.x.clamp(vis_left, vis_right), pos.y);
                        if let Some((sp, cross_track)) = hit_test_drag(
                            eff_pos,
                            anchor_tr,
                            &layouts,
                            origin,
                            grid_origin_x,
                            gutter_rect.right(),
                        ) {
                            editor.update_drag_selection(sp, cross_track);
                        }
                    }
                }
            } else if response.clicked() {
                scroll.drag_selecting = false;
                let press_pos = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| response.interact_pointer_pos());
                if let Some(pos) = response.interact_pointer_pos() {
                    let from_resize_border = press_pos.is_some_and(is_in_window_resize_border);
                    if !from_resize_border && pos.y > ruler_rect.bottom() {
                        let shift = ui.input(|i| i.modifiers.shift);
                        if let Some((ti, sp, vs)) = hit_test_grid(
                            pos,
                            &editor.song,
                            &layouts,
                            origin,
                            grid_origin_x,
                            track_header_h,
                            row_h,
                            gutter_rect.right(),
                        ) {
                            if shift {
                                let anchor = editor
                                    .selection_anchor
                                    .unwrap_or((editor.cursor.track_idx, editor.cursor.space_idx));
                                editor.selection_anchor = Some(anchor);
                                if ti == anchor.0 {
                                    editor.select_all_tracks = false;
                                    editor.selection = Some(SelectionRange {
                                        track_idx: ti,
                                        start_space: anchor.1.min(sp),
                                        end_space: anchor.1.max(sp),
                                    });
                                    editor.set_cursor(ti, sp, vs);
                                } else {
                                    let plain = editor.song.tracks[ti].track_space_to_plain(sp);
                                    let anchor_sp = editor.song.tracks[anchor.0].plain_to_track_space(plain);
                                    editor.select_all_tracks = true;
                                    editor.selection = Some(SelectionRange {
                                        track_idx: anchor.0,
                                        start_space: anchor.1.min(anchor_sp),
                                        end_space: anchor.1.max(anchor_sp),
                                    });
                                    editor.set_cursor(anchor.0, anchor_sp, vs);
                                }
                            } else {
                                editor.selection = None;
                                editor.select_all_tracks = false;
                                editor.selection_anchor = Some((ti, sp));
                                editor.set_cursor(ti, sp, vs);
                                action = CanvasAction::PreviewSpace;
                            }
                        } else {
                            let rel_y = pos.y - origin.y;
                            if let Some(tl) = layouts
                                .iter()
                                .find(|tl| rel_y >= tl.y_top && rel_y <= tl.y_top + track_header_h)
                            {
                                editor.set_cursor(tl.track_idx, editor.cursor.space_idx, 0);
                            }
                        }
                    }
                }
            }
        }
    });

    // Save viewport bounds & auto-follow moving playhead
    let cur_scroll_x = scroll_out.state.offset.x;
    let view_grid_w = (scroll_out.inner_rect.width() - gutter_w).max(120.0);
    scroll.last_scroll_x = cur_scroll_x;
    scroll.last_scroll_y = scroll_out.state.offset.y;
    scroll.last_view_grid_w = view_grid_w;
    scroll.last_viewport_w = scroll_out.inner_rect.width().max(120.0);
    scroll.last_viewport_h = scroll_out.inner_rect.height().max(80.0);

    if playback.is_playing {
        if scroll.last_followed_playhead != Some(playback.current_plain_space) {
            scroll.last_followed_playhead = Some(playback.current_plain_space);
            let px = time_grid.plain_col_x(playback.current_plain_space);
            let pw = time_grid.plain_col_w(playback.current_plain_space);
            if px < cur_scroll_x + 6.0 || px + pw > cur_scroll_x + view_grid_w - 24.0 * zoom {
                let target = if options.scroll_bar_at_a_time {
                    let bars = editor.song.sorted_bar_starts();
                    let bar_start = bars
                        .iter()
                        .copied()
                        .rfind(|&b| b <= playback.current_plain_space)
                        .unwrap_or(playback.current_plain_space);
                    (time_grid.plain_col_x(bar_start) - 16.0 * zoom).max(0.0)
                } else {
                    (px - view_grid_w * 0.25).max(0.0)
                };
                scroll.pending_scroll_x = Some(target);
            }
        }
    } else {
        scroll.last_followed_playhead = None;
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn draw_selection_overlay(
    painter: &egui::Painter,
    layouts: &[TrackLayout],
    sel: SelectionRange,
    all_tracks: bool,
    grid_origin_x: f32,
    origin_y: f32,
    row_h: f32,
    fill: Color32,
    border: Color32,
) {
    let Some(anchor_tl) = layouts.get(sel.track_idx) else { return };
    let (Some(s0), Some(s1)) = (
        anchor_tl.spaces.get(sel.start_space),
        anchor_tl.spaces.get(sel.end_space),
    ) else {
        return;
    };
    let x0 = grid_origin_x + s0.x;
    let x1 = grid_origin_x + s1.x + s1.w;

    for tl in layouts {
        if (!all_tracks && tl.track_idx != sel.track_idx) || tl.expand_t <= 0.01 {
            continue;
        }
        let top = origin_y + tl.string_ys.first().copied().unwrap_or(tl.y_top) - row_h * 0.5;
        let bot = (origin_y + tl.string_ys.last().copied().unwrap_or(tl.y_bottom) + row_h * 0.5)
            .min(origin_y + tl.y_bottom);
        if bot <= top {
            continue;
        }
        let rect = Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x1, bot));
        painter.rect_filled(rect, CornerRadius::same(2), fill);
        painter.rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    }
}

/// Returns `(track_idx, space_idx, visual_string)`. Left-clicking the track header, collapsed tracks, or track effects row is ignored.
#[allow(clippy::too_many_arguments)]
fn hit_test_grid(
    pos: Pos2,
    song: &Song,
    layouts: &[TrackLayout],
    origin: Pos2,
    grid_origin_x: f32,
    track_header_h: f32,
    row_h: f32,
    gutter_right: f32,
) -> Option<(usize, usize, isize)> {
    if pos.x < gutter_right {
        return None;
    }
    let rel_x = (pos.x - grid_origin_x).max(0.0);
    let rel_y = pos.y - origin.y;

    for tl in layouts {
        if tl.expand_t <= 0.5 || rel_y < tl.y_top + track_header_h || rel_y > tl.y_bottom {
            continue;
        }
        let tr = &song.tracks[tl.track_idx];
        if tl.spaces.is_empty() {
            continue;
        }
        let sp = tl
            .spaces
            .iter()
            .position(|s| rel_x >= s.x && rel_x < s.x + s.w)
            .unwrap_or_else(|| tl.spaces.len().saturating_sub(1));

        if (rel_y - tl.fx_y).abs() <= row_h * 0.6 {
            return None;
        }
        if let Some(ty) = tl.top_text_y {
            if (rel_y - ty).abs() <= row_h * 0.5 {
                return Some((tl.track_idx, sp, -1));
            }
        }
        if let Some(by) = tl.bottom_text_y {
            if (rel_y - by).abs() <= row_h * 0.5 {
                return Some((tl.track_idx, sp, tr.string_count as isize));
            }
        }
        let mut best_vs = 0isize;
        let mut best_dist = f32::MAX;
        for (vs, &sy) in tl.string_ys.iter().enumerate() {
            let d = (rel_y - sy).abs();
            if d < best_dist {
                best_dist = d;
                best_vs = vs as isize;
            }
        }
        return Some((tl.track_idx, sp, best_vs));
    }
    None
}

fn hit_test_drag(
    pos: Pos2,
    anchor_track: usize,
    layouts: &[TrackLayout],
    origin: Pos2,
    grid_origin_x: f32,
    gutter_right: f32,
) -> Option<(usize, bool)> {
    let anchor_tl = layouts.get(anchor_track)?;
    if anchor_tl.expand_t <= 0.5 || anchor_tl.spaces.is_empty() {
        return None;
    }
    let rel_x = (pos.x.max(gutter_right) - grid_origin_x).max(0.0);
    let rel_y = pos.y - origin.y;
    let sp = anchor_tl
        .spaces
        .iter()
        .position(|s| rel_x >= s.x && rel_x < s.x + s.w)
        .unwrap_or_else(|| anchor_tl.spaces.len().saturating_sub(1));
    let cross_track = rel_y < anchor_tl.y_top || rel_y > anchor_tl.y_bottom;
    Some((sp, cross_track))
}
