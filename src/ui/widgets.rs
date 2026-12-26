use crate::theme::ThemeColors;
use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin,
    Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetText,
};

/// Rabit draws its dialogs with 10.5–12 pt text. macOS controls use 13 pt, so on the Mac
/// dialog text and the widths that hold it are scaled up from Rabit's numbers.
const UI_SCALE: f32 = if cfg!(target_os = "macos") { 13.0 / 12.0 } else { 1.0 };

/// Dialog font size (Rabit's 12 pt body text becomes 13 pt on macOS).
pub fn fs(size: f32) -> f32 {
    if cfg!(target_os = "macos") { (size * UI_SCALE * 2.0).round() / 2.0 } else { size }
}

/// Dialog width or control size, scaled to match `fs`.
pub fn px(size: f32) -> f32 {
    if cfg!(target_os = "macos") { (size * 1.12).round() } else { size }
}

/// Left plus right padding of a dialog body or footer.
pub const DIALOG_PAD_2X: f32 = if cfg!(target_os = "macos") { 40.0 } else { 28.0 };

/// Derived UI palette computed from Rabit's active `ThemeColors`.
/// Ensures all modernized dialogs and controls inherit colors from any dark,
/// light, or custom user theme with readable contrast.
#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub bg: Color32,
    pub surface: Color32,
    pub header_bg: Color32,
    pub tab_strip_bg: Color32,
    pub input_bg: Color32,
    pub footer_bg: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub border_hover: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_fg: Color32,
    pub is_light: bool,
}

impl ThemePalette {
    pub fn from_colors(colors: &ThemeColors) -> Self {
        let bg = ThemeColors::c(colors.chrome_bg);
        let surface = ThemeColors::c(colors.chrome_surface);
        let border = ThemeColors::c(colors.chrome_border);
        let text = ThemeColors::c(colors.chrome_text);
        let accent = ThemeColors::c(colors.accent);
        let is_light =
            (bg.r() as u16 + bg.g() as u16 + bg.b() as u16) > 384;

        let mix = |a: Color32, b: Color32, t: f32| -> Color32 {
            let lerp = |x: u8, y: u8| -> u8 {
                (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8
            };
            Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
        };

        let header_bg = if is_light {
            mix(bg, Color32::WHITE, 0.25)
        } else {
            mix(bg, Color32::WHITE, 0.045)
        };
        let tab_strip_bg = if is_light {
            mix(bg, Color32::BLACK, 0.05)
        } else {
            mix(bg, Color32::BLACK, 0.22)
        };
        let input_bg = if is_light {
            Color32::WHITE
        } else {
            mix(bg, Color32::BLACK, 0.26)
        };
        let footer_bg = if is_light {
            mix(bg, Color32::BLACK, 0.03)
        } else {
            mix(bg, Color32::BLACK, 0.14)
        };
        let border_subtle = mix(bg, border, 0.55);
        let border_hover = mix(border, text, 0.28);
        let text_muted = mix(bg, text, 0.62);
        let accent_hover = if is_light {
            mix(accent, Color32::BLACK, 0.12)
        } else {
            mix(accent, Color32::WHITE, 0.16)
        };
        let accent_luma =
            0.299 * accent.r() as f32 + 0.587 * accent.g() as f32 + 0.114 * accent.b() as f32;
        let accent_fg = if accent_luma > 165.0 {
            Color32::from_rgb(18, 18, 22)
        } else {
            Color32::WHITE
        };

        Self {
            bg,
            surface,
            header_bg,
            tab_strip_bg,
            input_bg,
            footer_bg,
            border,
            border_subtle,
            border_hover,
            text,
            text_muted,
            accent,
            accent_hover,
            accent_fg,
            is_light,
        }
    }

    pub fn window_shadow(&self) -> egui::epaint::Shadow {
        egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 45 } else { 120 }),
        }
    }

    pub fn popup_shadow(&self) -> egui::epaint::Shadow {
        egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 38 } else { 105 }),
        }
    }
}

/// Shared custom title bar for modern borderless dialog windows.
/// Returns `(drag_response, close_pressed, close_clicked)`.
#[cfg(not(target_os = "macos"))]
fn render_modern_title_bar(
    ui: &mut Ui,
    palette: &ThemePalette,
    id: Id,
    title: &str,
    width: f32,
    hdr_h: f32,
) -> (Response, bool, bool) {
    let mut closed = false;
    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(Vec2::new(width, hdr_h), Sense::drag());
    let top_round = CornerRadius {
        nw: 5,
        ne: 5,
        sw: 0,
        se: 0,
    };
    ui.painter()
        .rect_filled(hdr_rect, top_round, palette.header_bg);
    ui.painter().line_segment(
        [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
        Stroke::new(1.0_f32, palette.border_subtle),
    );

    let close_pressed;
    if cfg!(target_os = "macos") {
        let dot_center = Pos2::new(hdr_rect.left() + 18.0, hdr_rect.center().y);
        let dot_rect = Rect::from_center_size(dot_center, Vec2::splat(16.0));
        let close_resp = ui
            .interact(dot_rect, id.with("win_close"), Sense::click())
            .on_hover_text("Close");
        close_pressed = close_resp.is_pointer_button_down_on();
        let dot_color = if close_resp.hovered() {
            Color32::from_rgb(255, 95, 87)
        } else {
            Color32::from_rgb(235, 85, 77)
        };
        ui.painter().circle_filled(dot_center, 6.0, dot_color);
        if close_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let x_col = Color32::from_rgb(70, 14, 12);
            let r = 2.4_f32;
            ui.painter().line_segment(
                [
                    Pos2::new(dot_center.x - r, dot_center.y - r),
                    Pos2::new(dot_center.x + r, dot_center.y + r),
                ],
                Stroke::new(1.3_f32, x_col),
            );
            ui.painter().line_segment(
                [
                    Pos2::new(dot_center.x + r, dot_center.y - r),
                    Pos2::new(dot_center.x - r, dot_center.y + r),
                ],
                Stroke::new(1.3_f32, x_col),
            );
        }
        if close_resp.clicked() {
            closed = true;
        }
        // macOS centres window titles; the close dot stays on the left.
        ui.painter().text(
            hdr_rect.center(),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(13.0),
            palette.text,
        );
    } else {
        ui.painter().text(
            Pos2::new(hdr_rect.left() + 12.0, hdr_rect.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(13.0),
            palette.text,
        );
        let close_size = Vec2::splat(22.0);
        let close_rect = Rect::from_center_size(
            Pos2::new(hdr_rect.right() - 18.0, hdr_rect.center().y),
            close_size,
        );
        let close_resp = ui
            .interact(close_rect, id.with("win_close"), Sense::click())
            .on_hover_text("Close");
        close_pressed = close_resp.is_pointer_button_down_on();
        if close_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter().rect_filled(
                close_rect,
                CornerRadius::same(4),
                if palette.is_light {
                    Color32::from_black_alpha(18)
                } else {
                    Color32::from_white_alpha(20)
                },
            );
        }
        let x_col = if close_resp.hovered() {
            palette.text
        } else {
            palette.text_muted
        };
        let c = close_rect.center();
        let r = 4.2_f32;
        ui.painter().line_segment(
            [Pos2::new(c.x - r, c.y - r), Pos2::new(c.x + r, c.y + r)],
            Stroke::new(1.4_f32, x_col),
        );
        ui.painter().line_segment(
            [Pos2::new(c.x + r, c.y - r), Pos2::new(c.x - r, c.y + r)],
            Stroke::new(1.4_f32, x_col),
        );
        if close_resp.clicked() {
            closed = true;
        }
    }

    (hdr_resp, close_pressed, closed)
}

/// Renders a modern borderless draggable dialog window with a custom title bar
/// and platform-appropriate close button (left traffic-light dot on macOS,
/// right-aligned X on Windows/Linux).
///
/// Returns `true` if the user clicked the window close button.
pub fn modern_window(
    ctx: &Context,
    palette: &ThemePalette,
    id: Id,
    title: &str,
    default_width: f32,
    add_contents: impl FnOnce(&mut Ui, f32),
) -> bool {
    #[cfg(target_os = "macos")]
    {
        use super::mac_dialog::{window, Sizing};
        return window(ctx, palette, id, title, Sizing::Fit(px(default_width)), |ui, w, _h| add_contents(ui, w));
    }
    #[cfg(not(target_os = "macos"))]
    {
    let mut closed = false;
    let pos_id = id.with("win_pos");
    let size_id = id.with("win_last_size");
    let screen = ctx.screen_rect();

    let last_size = ctx
        .data(|d| d.get_temp::<Vec2>(size_id))
        .unwrap_or(Vec2::new(default_width, 420.0));
    let default_pos = Pos2::new(
        (screen.center().x - last_size.x * 0.5).max(screen.left() + 8.0),
        (screen.center().y - last_size.y * 0.5).max(screen.top() + 8.0),
    );
    let mut pos = ctx
        .data(|d| d.get_temp::<Pos2>(pos_id))
        .unwrap_or(default_pos);
    // Keep window reachable inside the viewport after window resizes.
    pos.x = pos
        .x
        .clamp(screen.left() + 4.0, (screen.right() - 120.0).max(screen.left() + 4.0));
    pos.y = pos
        .y
        .clamp(screen.top() + 4.0, (screen.bottom() - 48.0).max(screen.top() + 4.0));

    let win_rounding = CornerRadius::same(5);
    let frame = Frame::new()
        .fill(palette.bg)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(win_rounding)
        .inner_margin(Margin::ZERO)
        .shadow(palette.window_shadow());

    let area_resp = egui::Window::new(title)
        .id(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(false)
        .auto_sized()
        .current_pos(pos)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(default_width);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let hdr_h = 32.0_f32;
            let (hdr_resp, close_pressed, close_clicked) =
                render_modern_title_bar(ui, palette, id, title, default_width, hdr_h);
            if close_clicked {
                closed = true;
            }

            if hdr_resp.dragged() && !close_pressed {
                let next_pos = pos + hdr_resp.drag_delta();
                pos = Pos2::new(
                    next_pos
                        .x
                        .clamp(screen.left() + 4.0, (screen.right() - 120.0).max(screen.left() + 4.0)),
                    next_pos
                        .y
                        .clamp(screen.top() + 4.0, (screen.bottom() - 48.0).max(screen.top() + 4.0)),
                );
            }

            // Inner content area with standard item spacing restored inside caller
            add_contents(ui, default_width);

            // Re-stroke rounded outer frame cleanly on top so child strips never clip corners
            let full = ui.min_rect();
            ui.painter().rect_stroke(
                full,
                win_rounding,
                Stroke::new(1.0_f32, palette.border),
                StrokeKind::Inside,
            );
        });

    if let Some(resp) = area_resp {
        let win_size = resp.response.rect.size();
        ctx.data_mut(|d| {
            d.insert_temp(pos_id, pos);
            d.insert_temp(size_id, win_size);
        });
    }

    closed
    }
}

/// Resizable variant of `modern_window` used for views like Export ASCII Tablature.
/// Passes `(ui, win_w, body_h)` so contents can size precisely to the resized window.
pub fn modern_window_resizable(
    ctx: &Context,
    palette: &ThemePalette,
    id: Id,
    title: &str,
    default_size: Vec2,
    min_size: Vec2,
    add_contents: impl FnOnce(&mut Ui, f32, f32),
) -> bool {
    #[cfg(target_os = "macos")]
    {
        use super::mac_dialog::{window, Sizing};
        let sizing = Sizing::Resizable {
            default: default_size * UI_SCALE,
            min: min_size * UI_SCALE,
        };
        return window(ctx, palette, id, title, sizing, add_contents);
    }
    #[cfg(not(target_os = "macos"))]
    {
    let mut closed = false;
    let pos_id = id.with("win_pos");
    let screen = ctx.screen_rect();

    let default_pos = Pos2::new(
        (screen.center().x - default_size.x * 0.5).max(screen.left() + 8.0),
        (screen.center().y - default_size.y * 0.5).max(screen.top() + 8.0),
    );
    let mut pos = ctx
        .data(|d| d.get_temp::<Pos2>(pos_id))
        .unwrap_or(default_pos);
    pos.x = pos
        .x
        .clamp(screen.left() + 4.0, (screen.right() - 120.0).max(screen.left() + 4.0));
    pos.y = pos
        .y
        .clamp(screen.top() + 4.0, (screen.bottom() - 48.0).max(screen.top() + 4.0));

    let win_rounding = CornerRadius::same(5);
    let frame = Frame::new()
        .fill(palette.bg)
        .stroke(Stroke::new(1.0_f32, palette.border))
        .corner_radius(win_rounding)
        .inner_margin(Margin::ZERO)
        .shadow(palette.window_shadow());

    let max_size = Vec2::new(
        (screen.width() - 16.0).max(min_size.x),
        (screen.height() - 16.0).max(min_size.y),
    );
    let clamped_default = Vec2::new(
        default_size.x.clamp(min_size.x, max_size.x),
        default_size.y.clamp(min_size.y, max_size.y),
    );

    let area_resp = egui::Window::new(title)
        .id(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(true)
        .movable(false)
        .default_size(clamped_default)
        .min_size(min_size)
        .max_size(max_size)
        .current_pos(pos)
        .frame(frame)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let win_w = ui.available_width().max(min_size.x);
            let win_h = ui.available_height().max(min_size.y);
            let hdr_h = 32.0_f32;
            let (hdr_resp, close_pressed, close_clicked) =
                render_modern_title_bar(ui, palette, id, title, win_w, hdr_h);
            if close_clicked {
                closed = true;
            }
            if hdr_resp.dragged() && !close_pressed {
                let next_pos = pos + hdr_resp.drag_delta();
                pos = Pos2::new(
                    next_pos
                        .x
                        .clamp(screen.left() + 4.0, (screen.right() - 120.0).max(screen.left() + 4.0)),
                    next_pos
                        .y
                        .clamp(screen.top() + 4.0, (screen.bottom() - 48.0).max(screen.top() + 4.0)),
                );
            }

            let body_h = (win_h - hdr_h).max(80.0);
            add_contents(ui, win_w, body_h);

            let full = ui.max_rect();
            ui.painter().rect_stroke(
                full,
                win_rounding,
                Stroke::new(1.0_f32, palette.border),
                StrokeKind::Inside,
            );
        });

    if area_resp.is_some() {
        ctx.data_mut(|d| {
            d.insert_temp(pos_id, pos);
        });
    }

    closed
    }
}

/// Padding wrapper for a dialog body section (below title bar/tabs and above footer).
pub fn modern_body(ui: &mut Ui, pad_x: i8, pad_y: i8, add_contents: impl FnOnce(&mut Ui)) {
    let (pad_x, pad_y, gap_y) = if cfg!(target_os = "macos") {
        (pad_x.max((DIALOG_PAD_2X * 0.5) as i8), pad_y + 6, 8.0)
    } else {
        (pad_x, pad_y, 6.0)
    };
    Frame::new()
        .inner_margin(Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, gap_y);
            add_contents(ui);
        });
}

/// Attached folder-style tabs sitting flush on a recessed strip with a hairline bottom border.
/// The active tab merges seamlessly into the `palette.bg` body below with an accent top edge.
pub fn modern_tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    width: f32,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    let mut changed = false;
    let strip_h = if cfg!(target_os = "macos") { 34.0_f32 } else { 28.0_f32 };
    let tab_top_pad = 4.0_f32;
    let (strip_rect, _) = ui.allocate_exact_size(Vec2::new(width, strip_h), Sense::hover());

    ui.painter()
        .rect_filled(strip_rect, CornerRadius::ZERO, palette.tab_strip_bg);
    // Baseline divider drawn before the active tab so the active tab erases its segment
    ui.painter().line_segment(
        [
            Pos2::new(strip_rect.left(), strip_rect.bottom() - 0.5),
            Pos2::new(strip_rect.right(), strip_rect.bottom() - 0.5),
        ],
        Stroke::new(1.0_f32, palette.border),
    );

    let mut x = strip_rect.left() + 10.0;
    let base_id = ui.make_persistent_id(id_salt);
    let tab_round = CornerRadius {
        nw: 5,
        ne: 5,
        sw: 0,
        se: 0,
    };

    for (idx, &(value, label)) in items.iter().enumerate() {
        let is_active = *current == value;
        let galley = ui.painter().layout_no_wrap(
            label.to_string(),
            FontId::proportional(fs(12.0)),
            if is_active {
                palette.text
            } else {
                palette.text_muted
            },
        );
        let tab_w = (galley.size().x + 22.0).max(58.0);
        let tab_rect = Rect::from_min_max(
            Pos2::new(x, strip_rect.top() + tab_top_pad),
            Pos2::new(x + tab_w, strip_rect.bottom()),
        );
        let resp = ui.interact(tab_rect, base_id.with(idx), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if is_active {
            ui.painter().rect_filled(tab_rect, tab_round, palette.bg);
            // Left, top, and right strokes (bottom open so tab merges into body)
            ui.painter().rect_stroke(
                tab_rect,
                tab_round,
                Stroke::new(1.0_f32, palette.border),
                StrokeKind::Inside,
            );
            // Cover the bottom stroke seamlessly with body background
            ui.painter().line_segment(
                [
                    Pos2::new(tab_rect.left() + 1.0, tab_rect.bottom() - 0.5),
                    Pos2::new(tab_rect.right() - 1.0, tab_rect.bottom() - 0.5),
                ],
                Stroke::new(2.0_f32, palette.bg),
            );
            // Crisp accent top bar matching Rabit's document tabs
            let accent_bar = Rect::from_min_max(
                Pos2::new(tab_rect.left() + 2.0, tab_rect.top() + 0.5),
                Pos2::new(tab_rect.right() - 2.0, tab_rect.top() + 2.5),
            );
            ui.painter()
                .rect_filled(accent_bar, CornerRadius::same(1), palette.accent);
        } else if resp.hovered() {
            let hover_fill = if palette.is_light {
                Color32::from_black_alpha(10)
            } else {
                Color32::from_white_alpha(12)
            };
            ui.painter().rect_filled(tab_rect, tab_round, hover_fill);
        }

        let fg = if is_active || resp.hovered() {
            palette.text
        } else {
            palette.text_muted
        };
        ui.painter().text(
            tab_rect.center() + Vec2::new(0.0, 0.5),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(fs(12.0)),
            fg,
        );

        if resp.clicked() && !is_active {
            *current = value;
            changed = true;
        }
        x += tab_w + 2.0;
    }

    changed
}

/// Elevated rounded footer bar with top hairline divider and right-aligned action buttons.
pub fn modern_footer(
    ui: &mut Ui,
    palette: &ThemePalette,
    width: f32,
    add_buttons_rtl: impl FnOnce(&mut Ui),
) {
    let bot_round = CornerRadius {
        nw: 0,
        ne: 0,
        sw: 5,
        se: 5,
    };
    let row_h = 26.0_f32;
    let content_w = (width - DIALOG_PAD_2X).max(80.0);
    let frame_resp = Frame::new()
        .fill(palette.footer_bg)
        .corner_radius(bot_round)
        .inner_margin(Margin::symmetric((DIALOG_PAD_2X * 0.5) as i8, if cfg!(target_os = "macos") { 12 } else { 8 }))
        .show(ui, |ui| {
            ui.set_width(content_w);
            ui.allocate_ui_with_layout(
                Vec2::new(content_w, row_h),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                    add_buttons_rtl(ui);
                },
            );
        });
    let frect = frame_resp.response.rect;
    ui.painter().line_segment(
        [
            Pos2::new(frect.left(), frect.top() + 0.5),
            Pos2::new(frect.right(), frect.top() + 0.5),
        ],
        Stroke::new(1.0_f32, palette.border_subtle),
    );
}

/// Section heading with optional hairline divider above and muted description below.
pub fn modern_section_header(
    ui: &mut Ui,
    palette: &ThemePalette,
    title: &str,
    subtitle: Option<&str>,
    with_divider: bool,
) {
    if with_divider {
        ui.add_space(2.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().line_segment(
            [r.left_center(), r.right_center()],
            Stroke::new(1.0_f32, palette.border_subtle),
        );
        ui.add_space(2.0);
    }
    ui.label(
        egui::RichText::new(title)
            .size(fs(12.0))
            .strong()
            .color(palette.text),
    );
    if let Some(sub) = subtitle {
        ui.label(
            egui::RichText::new(sub)
                .size(fs(11.0))
                .color(palette.text_muted),
        );
    }
}

/// Accent-filled primary action button (OK, Save, Create).
pub fn modern_primary_button(ui: &mut Ui, palette: &ThemePalette, label: &str) -> Response {
    let min_size = Vec2::new(px(68.0), 26.0);
    let text_galley = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::proportional(fs(12.0)),
        palette.accent_fg,
    );
    let desired = Vec2::new(
        (text_galley.size().x + 22.0).max(min_size.x),
        min_size.y,
    );
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    #[cfg(target_os = "macos")]
    if super::mac_dialog::take_default_press(&resp) {
        resp.flags |= egui::response::Flags::FAKE_PRIMARY_CLICKED;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let fill = if resp.hovered() || resp.is_pointer_button_down_on() {
        palette.accent_hover
    } else {
        palette.accent
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(5),
            Stroke::new(1.5_f32, palette.text),
            StrokeKind::Outside,
        );
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(fs(12.0)),
        palette.accent_fg,
    );
    resp
}

/// Outlined surface secondary button (Cancel, Apply, Reset, etc.).
pub fn modern_secondary_button(ui: &mut Ui, palette: &ThemePalette, label: &str) -> Response {
    let min_size = Vec2::new(px(68.0), 26.0);
    let text_galley = ui.painter().layout_no_wrap(
        label.to_string(),
        FontId::proportional(fs(12.0)),
        palette.text,
    );
    let desired = Vec2::new(
        (text_galley.size().x + 22.0).max(min_size.x),
        min_size.y,
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    #[cfg(target_os = "macos")]
    super::mac_dialog::keep_return(&resp);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let fill = if resp.is_pointer_button_down_on() {
        palette.input_bg
    } else if resp.hovered() {
        if palette.is_light {
            Color32::from_black_alpha(12)
        } else {
            Color32::from_white_alpha(14)
        }
    } else {
        palette.surface
    };
    let stroke_col = if resp.has_focus() {
        palette.accent
    } else if resp.hovered() {
        palette.border_hover
    } else {
        palette.border
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, stroke_col),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(fs(12.0)),
        palette.text,
    );
    resp
}

/// Modern accent-filled rounded checkbox with crisp vector checkmark.
pub fn modern_checkbox(
    ui: &mut Ui,
    palette: &ThemePalette,
    checked: &mut bool,
    label: &str,
) -> Response {
    let box_sz = 15.0_f32;
    let gap = if label.is_empty() { 0.0 } else { 7.0 };
    let font = FontId::proportional(fs(12.0));
    let galley = if label.is_empty() {
        None
    } else {
        Some(ui.painter().layout_no_wrap(label.to_string(), font.clone(), palette.text))
    };
    let label_w = galley.as_ref().map_or(0.0, |g| g.size().x);
    let total_w = box_sz + gap + label_w;
    let total_h = 19.0_f32;

    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }

    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - box_sz * 0.5),
        Vec2::splat(box_sz),
    );
    let rounding = CornerRadius::same(3);
    if *checked {
        let fill = if resp.hovered() {
            palette.accent_hover
        } else {
            palette.accent
        };
        ui.painter().rect_filled(box_rect, rounding, fill);
        let p0 = Pos2::new(box_rect.left() + 3.5, box_rect.top() + 7.8);
        let p1 = Pos2::new(box_rect.left() + 6.4, box_rect.top() + 10.7);
        let p2 = Pos2::new(box_rect.left() + 11.4, box_rect.top() + 4.7);
        let stroke = Stroke::new(1.8_f32, palette.accent_fg);
        ui.painter().line_segment([p0, p1], stroke);
        ui.painter().line_segment([p1, p2], stroke);
    } else {
        ui.painter()
            .rect_filled(box_rect, rounding, palette.input_bg);
        let border_col = if resp.hovered() || resp.has_focus() {
            palette.accent
        } else {
            palette.border
        };
        ui.painter().rect_stroke(
            box_rect,
            rounding,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            box_rect.expand(1.5),
            CornerRadius::same(4),
            Stroke::new(1.2_f32, palette.accent),
            StrokeKind::Outside,
        );
    }

    if let Some(g) = galley {
        let text_pos = Pos2::new(box_rect.right() + gap, rect.center().y - g.size().y * 0.5);
        ui.painter().galley(text_pos, g, palette.text);
    }

    resp
}

/// Modern filled-track horizontal slider operating on normalized f64 values.
pub fn modern_slider_f64(
    ui: &mut Ui,
    palette: &ThemePalette,
    value: &mut f64,
    min: f64,
    max: f64,
    width: f32,
) -> Response {
    let height = 19.0_f32;
    let enabled = ui.is_enabled();
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width.max(40.0), height), sense);
    let pad_x = 6.5_f32;
    let rail_left = rect.left() + pad_x;
    let rail_right = (rect.right() - pad_x).max(rail_left + 1.0);
    let rail_w = rail_right - rail_left;
    let cy = rect.center().y;
    let span = (max - min).max(1e-9);

    if enabled && (resp.clicked() || resp.dragged()) {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = ((p.x - rail_left) / rail_w).clamp(0.0, 1.0) as f64;
            let next = min + t * span;
            if (next - *value).abs() > 1e-6 {
                *value = next;
                resp.mark_changed();
            }
        }
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let t = ((*value - min) / span).clamp(0.0, 1.0) as f32;
    let thumb_x = rail_left + t * rail_w;
    let rail_h = 4.0_f32;
    let rail_rect = Rect::from_min_max(
        Pos2::new(rail_left, cy - rail_h * 0.5),
        Pos2::new(rail_right, cy + rail_h * 0.5),
    );
    let rail_bg = if palette.is_light {
        Color32::from_black_alpha(30)
    } else {
        palette.border
    };
    ui.painter()
        .rect_filled(rail_rect, CornerRadius::same(2), rail_bg);

    let active_color = if enabled {
        if resp.hovered() || resp.dragged() {
            palette.accent_hover
        } else {
            palette.accent
        }
    } else {
        palette.text_muted
    };
    if t > 0.002 {
        let fill_rect = Rect::from_min_max(
            Pos2::new(rail_left, cy - rail_h * 0.5),
            Pos2::new(thumb_x, cy + rail_h * 0.5),
        );
        ui.painter()
            .rect_filled(fill_rect, CornerRadius::same(2), active_color);
    }

    let thumb_r = if enabled && (resp.hovered() || resp.dragged()) {
        6.8_f32
    } else {
        5.8_f32
    };
    if enabled && resp.dragged() {
        let halo = Color32::from_rgba_unmultiplied(
            palette.accent.r(),
            palette.accent.g(),
            palette.accent.b(),
            60,
        );
        ui.painter()
            .circle_filled(Pos2::new(thumb_x, cy), thumb_r + 3.0, halo);
    }
    ui.painter()
        .circle_filled(Pos2::new(thumb_x, cy), thumb_r, active_color);

    resp
}

pub fn modern_slider_u8(
    ui: &mut Ui,
    palette: &ThemePalette,
    val: &mut u8,
    min: u8,
    max: u8,
    width: f32,
) -> Response {
    let mut f = *val as f64;
    let resp = modern_slider_f64(ui, palette, &mut f, min as f64, max as f64, width);
    if resp.changed() {
        *val = f.round().clamp(min as f64, max as f64) as u8;
    }
    resp
}

pub fn modern_slider_i16(
    ui: &mut Ui,
    palette: &ThemePalette,
    val: &mut i16,
    min: i16,
    max: i16,
    width: f32,
) -> Response {
    let mut f = *val as f64;
    let resp = modern_slider_f64(ui, palette, &mut f, min as f64, max as f64, width);
    if resp.changed() {
        *val = f.round().clamp(min as f64, max as f64) as i16;
    }
    resp
}

pub fn modern_slider_f32(
    ui: &mut Ui,
    palette: &ThemePalette,
    val: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    width: f32,
) -> Response {
    let mut f = *val as f64;
    let resp = modern_slider_f64(ui, palette, &mut f, min as f64, max as f64, width);
    if resp.changed() {
        let stepped = if step > 0.0 {
            ((f / step as f64).round() * step as f64).clamp(min as f64, max as f64)
        } else {
            f.clamp(min as f64, max as f64)
        };
        *val = stepped as f32;
    }
    resp
}

/// Selects the whole number when its box gets focus from a jump key, so that typing
/// replaces it. egui only does this for clicks and Tab.
fn select_number_on_focus(r: &Response) {
    let key = egui::Id::new("number_box_focus");
    let known = r.ctx.data(|d| d.get_temp::<egui::Id>(key)) == Some(r.id);
    if r.has_focus() == known {
        return;
    }
    if known {
        r.ctx.data_mut(|d| d.remove::<egui::Id>(key));
    } else if let Some(mut state) = egui::text_edit::TextEditState::load(&r.ctx, r.id) {
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(64),
        );
        state.cursor.set_char_range(Some(all));
        state.store(&r.ctx, r.id);
        r.ctx.data_mut(|d| d.insert_temp(key, r.id));
    }
}

/// Rounded inset numeric input box wrapping `egui::DragValue` with consistent height
/// and accent focus ring. Returns the inner `DragValue` response so keyboard focus
/// and `Enter` confirmation work natively.
pub fn modern_number_box<Num: egui::emath::Numeric>(
    ui: &mut Ui,
    palette: &ThemePalette,
    val: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    width: f32,
) -> Response {
    let enabled = ui.is_enabled();
    let frame_out = Frame::new()
        .fill(if enabled { palette.input_bg } else { palette.surface })
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.set_width((width - 12.0).max(28.0));
            let v = ui.visuals_mut();
            v.widgets.inactive.bg_fill = Color32::TRANSPARENT;
            v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            v.widgets.hovered.bg_fill = Color32::TRANSPARENT;
            v.widgets.hovered.weak_bg_fill = Color32::TRANSPARENT;
            v.widgets.active.bg_fill = Color32::TRANSPARENT;
            v.widgets.active.weak_bg_fill = Color32::TRANSPARENT;
            v.widgets.inactive.bg_stroke = Stroke::NONE;
            v.widgets.hovered.bg_stroke = Stroke::NONE;
            v.widgets.active.bg_stroke = Stroke::NONE;
            v.widgets.hovered.expansion = 0.0;
            v.widgets.active.expansion = 0.0;
            v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.text);
            ui.add_sized(
                Vec2::new(ui.available_width(), 16.0),
                egui::DragValue::new(val).range(range),
            )
        });
    let r = frame_out.inner;
    select_number_on_focus(&r);
    let stroke_col = if enabled && r.has_focus() {
        palette.accent
    } else if enabled && r.hovered() {
        palette.border_hover
    } else {
        palette.border
    };
    ui.painter().rect_stroke(
        frame_out.response.rect,
        CornerRadius::same(4),
        Stroke::new(if enabled && r.has_focus() { 1.3_f32 } else { 1.0_f32 }, stroke_col),
        StrokeKind::Inside,
    );
    r
}

/// Rounded inset single-line text input box matching `modern_number_box`.
pub fn modern_text_input(
    ui: &mut Ui,
    palette: &ThemePalette,
    text: &mut String,
    width: f32,
    hint: &str,
) -> Response {
    let enabled = ui.is_enabled();
    let frame_out = Frame::new()
        .fill(if enabled { palette.input_bg } else { palette.surface })
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.set_width((width - 14.0).max(40.0));
            ui.add(
                egui::TextEdit::singleline(text)
                    .frame(false)
                    .desired_width(ui.available_width())
                    .hint_text(hint),
            )
        });
    let r = frame_out.inner;
    let stroke_col = if enabled && r.has_focus() {
        palette.accent
    } else if enabled && r.hovered() {
        palette.border_hover
    } else {
        palette.border
    };
    ui.painter().rect_stroke(
        frame_out.response.rect,
        CornerRadius::same(4),
        Stroke::new(if enabled && r.has_focus() { 1.3_f32 } else { 1.0_f32 }, stroke_col),
        StrokeKind::Inside,
    );
    r
}

/// Styled dropdown wrapping `egui::ComboBox` so keyboard navigation and popup
/// positioning remain fully native while matching the rounded inset mockup style.
pub fn modern_combo<R>(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: impl Into<WidgetText>,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        v.widgets.inactive.bg_fill = palette.input_bg;
        v.widgets.inactive.weak_bg_fill = palette.input_bg;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text);
        v.widgets.inactive.corner_radius = CornerRadius::same(4);
        v.widgets.hovered.bg_fill = palette.surface;
        v.widgets.hovered.weak_bg_fill = palette.surface;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.border_hover);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text);
        v.widgets.hovered.corner_radius = CornerRadius::same(4);
        v.widgets.hovered.expansion = 0.0;
        v.widgets.active.bg_fill = palette.surface;
        v.widgets.active.weak_bg_fill = palette.surface;
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, palette.accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.text);
        v.widgets.active.corner_radius = CornerRadius::same(4);
        v.widgets.active.expansion = 0.0;
        v.widgets.open.bg_fill = palette.surface;
        v.widgets.open.weak_bg_fill = palette.surface;
        v.widgets.open.bg_stroke = Stroke::new(1.0_f32, palette.accent);
        v.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text);
        v.widgets.open.corner_radius = CornerRadius::same(4);
        ui.spacing_mut().button_padding = Vec2::new(8.0, 3.0);
        ui.spacing_mut().interact_size.y = 22.0;

        egui::ComboBox::from_id_salt(id_salt)
            .width(width)
            .selected_text(selected_text)
            .show_ui(ui, add_contents)
    })
    .inner
}

/// Styled dropdown with an auto-focused find-as-you-type filter box for large lists
/// (GM instruments, drum kits, metronome drum keys, chord/scale templates, etc.).
/// Returns `true` if the user selected a different value.
pub fn modern_searchable_combo<T: Clone + PartialEq>(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: impl Into<WidgetText>,
    current: &mut T,
    items: &[(T, String)],
) -> bool {
    modern_searchable_combo_resp(ui, palette, id_salt, width, selected_text, current, items).0
}

/// Same as `modern_searchable_combo`, but also returns the underlying `ComboBox`
/// button `Response` so callers can safely request keyboard focus on the real
/// widget (never on a non-focusable `Ui::scope` container).
pub fn modern_searchable_combo_resp<T: Clone + PartialEq>(
    ui: &mut Ui,
    palette: &ThemePalette,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: impl Into<WidgetText>,
    current: &mut T,
    items: &[(T, String)],
) -> (bool, Response) {
    let base_id = ui.make_persistent_id(&id_salt);
    let query_id = base_id.with("search_query");
    let focus_id = base_id.with("search_autofocus");
    let input_id = base_id.with("search_input");
    let mut changed = false;

    let resp = ui
        .scope(|ui| {
            let v = ui.visuals_mut();
            v.widgets.inactive.bg_fill = palette.input_bg;
            v.widgets.inactive.weak_bg_fill = palette.input_bg;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.inactive.corner_radius = CornerRadius::same(4);
            v.widgets.hovered.bg_fill = palette.surface;
            v.widgets.hovered.weak_bg_fill = palette.surface;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.border_hover);
            v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.hovered.corner_radius = CornerRadius::same(4);
            v.widgets.hovered.expansion = 0.0;
            v.widgets.active.bg_fill = palette.surface;
            v.widgets.active.weak_bg_fill = palette.surface;
            v.widgets.active.bg_stroke = Stroke::new(1.0_f32, palette.accent);
            v.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.active.corner_radius = CornerRadius::same(4);
            v.widgets.active.expansion = 0.0;
            v.widgets.open.bg_fill = palette.surface;
            v.widgets.open.weak_bg_fill = palette.surface;
            v.widgets.open.bg_stroke = Stroke::new(1.0_f32, palette.accent);
            v.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text);
            v.widgets.open.corner_radius = CornerRadius::same(4);
            ui.spacing_mut().button_padding = Vec2::new(8.0, 3.0);
            ui.spacing_mut().interact_size.y = 22.0;

            egui::ComboBox::from_id_salt(base_id)
                .width(width)
                // Popups stay inside their window, which can be a short dialog.
                .height((ui.ctx().screen_rect().height() - 40.0).clamp(120.0, 270.0))
                .selected_text(selected_text)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    let mut query = ui
                        .ctx()
                        .data(|d| d.get_temp::<String>(query_id))
                        .unwrap_or_default();
                    let mut needs_focus = ui
                        .ctx()
                        .data(|d| d.get_temp::<bool>(focus_id))
                        .unwrap_or(true);

                    let search_w = (width - 14.0).max(110.0);
                    let search_frame = Frame::new()
                        .fill(palette.input_bg)
                        .stroke(Stroke::new(1.0_f32, palette.border))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 3));
                    let mut enter_pressed = false;
                    search_frame.show(ui, |ui| {
                        ui.set_min_width(search_w);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                egui::RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS)
                                    .size(fs(12.0))
                                    .color(palette.text_muted),
                            );
                            let txt_w = (search_w - 42.0).max(60.0);
                            let te_resp = ui.add(
                                egui::TextEdit::singleline(&mut query)
                                    .id(input_id)
                                    .hint_text("Type to filter...")
                                    .frame(false)
                                    .desired_width(txt_w),
                            );
                            if needs_focus {
                                te_resp.request_focus();
                                needs_focus = false;
                            }
                            if (te_resp.has_focus() || te_resp.lost_focus())
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                enter_pressed = true;
                            }
                            if !query.is_empty()
                                && ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(egui_phosphor::regular::X)
                                                .size(fs(11.0))
                                                .color(palette.text_muted),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("Clear filter")
                                    .clicked()
                            {
                                query.clear();
                                needs_focus = true;
                            }
                        });
                    });

                    ui.add_space(3.0);
                    let (div_r, _) =
                        ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().line_segment(
                        [div_r.left_center(), div_r.right_center()],
                        Stroke::new(1.0_f32, palette.border_subtle),
                    );
                    ui.add_space(2.0);

                    let q_low = query.trim().to_lowercase();
                    let mut match_count = 0usize;
                    let mut first_match: Option<T> = None;
                    let mut picked = false;
                    for (val, label) in items {
                        if !q_low.is_empty() && !label.to_lowercase().contains(&q_low) {
                            continue;
                        }
                        if first_match.is_none() {
                            first_match = Some(val.clone());
                        }
                        match_count += 1;
                        let is_sel = *current == *val;
                        if ui.selectable_label(is_sel, label).clicked() {
                            if !is_sel {
                                *current = val.clone();
                                changed = true;
                            }
                            picked = true;
                        }
                    }

                    if enter_pressed && !picked {
                        if let Some(m) = first_match {
                            if *current != m {
                                *current = m;
                                changed = true;
                            }
                            picked = true;
                        }
                    }

                    if match_count == 0 {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new("No matches")
                                .size(fs(11.5))
                                .italics()
                                .color(palette.text_muted),
                        );
                    }

                    if picked {
                        ui.ctx().data_mut(|d| {
                            d.remove::<String>(query_id);
                            d.insert_temp(focus_id, true);
                        });
                        ui.memory_mut(|mem| {
                            mem.surrender_focus(input_id);
                            mem.close_popup();
                        });
                    } else {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(query_id, query);
                            d.insert_temp(focus_id, needs_focus);
                        });
                    }
                })
        })
        .inner;

    // Reset filter & re-arm autofocus once the dropdown popup closes.
    if resp.inner.is_none() {
        let needs_reset = ui.ctx().data(|d| {
            d.get_temp::<String>(query_id).is_some()
                || d.get_temp::<bool>(focus_id) == Some(false)
        });
        if needs_reset {
            ui.ctx().data_mut(|d| {
                d.remove::<String>(query_id);
                d.insert_temp(focus_id, true);
            });
        }
    }

    (changed, resp.response)
}

/// Renders a subtle muted form label aligned cleanly inside a two-column form grid.
pub fn form_label(ui: &mut Ui, palette: &ThemePalette, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(fs(12.0))
            .color(palette.text_muted),
    );
}
