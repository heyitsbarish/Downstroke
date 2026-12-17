//! macOS / Logic Pro–style replacements for egui's checkbox and radio button.
//!
//! Checked state uses the theme accent fill with a white glyph, like AppKit
//! controls in dark mode; unchecked boxes are a recessed rounded square.

use egui::{
    pos2, vec2, Color32, Id, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextStyle,
    TextWrapMode, Ui, Vec2, WidgetInfo, WidgetText, WidgetType,
};

const BOX: f32 = 14.0;
const GAP: f32 = 6.0;

fn accent_id() -> Id {
    Id::new("rabit_accent_color")
}

/// Stores the theme accent so custom widgets can paint with it.
pub fn set_accent(ctx: &egui::Context, accent: Color32) {
    ctx.data_mut(|d| d.insert_temp(accent_id(), accent));
}

pub fn accent(ui: &Ui) -> Color32 {
    ui.ctx()
        .data(|d| d.get_temp(accent_id()))
        .unwrap_or(Color32::from_rgb(0x3A, 0x8D, 0xF5))
}

fn toggle_layout(
    ui: &mut Ui,
    text: WidgetText,
) -> (Rect, Response, Option<std::sync::Arc<egui::Galley>>) {
    let galley = text.into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Button);
    let has_text = !galley.is_empty();
    let width = BOX + if has_text { GAP + galley.size().x } else { 0.0 };
    let height = galley.size().y.max(BOX).max(ui.spacing().interact_size.y * 0.85);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    (rect, resp, has_text.then_some(galley))
}

fn control_colors(ui: &Ui, resp: &Response, on: bool) -> (Color32, Stroke, Color32) {
    let v = ui.visuals();
    let enabled = ui.is_enabled();
    let accent = accent(ui);
    let mut fill = if on {
        accent
    } else {
        v.extreme_bg_color
    };
    let mut stroke = if on {
        Stroke::NONE
    } else {
        Stroke::new(1.0_f32, v.widgets.inactive.bg_stroke.color)
    };
    if enabled && resp.is_pointer_button_down_on() {
        fill = fill.linear_multiply(0.82);
    } else if enabled && resp.hovered() && !on {
        stroke = Stroke::new(1.0_f32, v.widgets.hovered.bg_stroke.color);
    }
    let mut glyph = Color32::WHITE;
    if !enabled {
        fill = fill.gamma_multiply(0.45);
        stroke.color = stroke.color.gamma_multiply(0.45);
        glyph = glyph.gamma_multiply(0.5);
    }
    (fill, stroke, glyph)
}

fn paint_label(ui: &Ui, rect: Rect, galley: Option<std::sync::Arc<egui::Galley>>) {
    if let Some(galley) = galley {
        let pos = Pos2::new(rect.left() + BOX + GAP, rect.center().y - galley.size().y * 0.5);
        let color = if ui.is_enabled() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        ui.painter().galley(pos, galley, color);
    }
}

pub fn checkbox(ui: &mut Ui, checked: &mut bool, text: impl Into<WidgetText>) -> Response {
    let (rect, mut resp, galley) = toggle_layout(ui, text.into());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    let label = galley.as_ref().map(|g| g.text().to_string()).unwrap_or_default();
    let on = *checked;
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, &label));

    if ui.is_rect_visible(rect) {
        let (fill, stroke, glyph) = control_colors(ui, &resp, on);
        let b = Rect::from_center_size(pos2(rect.left() + BOX * 0.5, rect.center().y), Vec2::splat(BOX));
        ui.painter().rect(b, 3.5, fill, stroke, StrokeKind::Inside);
        if on {
            let p = |x: f32, y: f32| pos2(b.left() + b.width() * x, b.top() + b.height() * y);
            ui.painter().add(Shape::line(
                vec![p(0.26, 0.53), p(0.43, 0.70), p(0.75, 0.32)],
                Stroke::new(1.8_f32, glyph),
            ));
        }
        paint_label(ui, rect, galley);
    }
    resp
}

pub fn radio(ui: &mut Ui, selected: bool, text: impl Into<WidgetText>) -> Response {
    let (rect, resp, galley) = toggle_layout(ui, text.into());
    let label = galley.as_ref().map(|g| g.text().to_string()).unwrap_or_default();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), selected, &label));

    if ui.is_rect_visible(rect) {
        let (fill, stroke, glyph) = control_colors(ui, &resp, selected);
        let c = pos2(rect.left() + BOX * 0.5, rect.center().y);
        ui.painter().circle(c, BOX * 0.5, fill, stroke);
        if selected {
            ui.painter().circle_filled(c, 3.0, glyph);
        }
        paint_label(ui, rect, galley);
    }
    resp
}

pub fn radio_value<V: PartialEq>(
    ui: &mut Ui,
    current: &mut V,
    alternative: V,
    text: impl Into<WidgetText>,
) -> Response {
    let mut resp = radio(ui, *current == alternative, text);
    if resp.clicked() && *current != alternative {
        *current = alternative;
        resp.mark_changed();
    }
    resp
}
