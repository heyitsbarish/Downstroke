//! macOS: shows each dialog in its own native window instead of an overlay drawn
//! inside the main window, so it has a real title bar and can be dragged anywhere.
//!
//! `show` opens the native window and runs the dialog code inside it (so key presses,
//! focus and popups belong to that window). `window` is what `modern_window` and
//! `modern_window_resizable` draw with on macOS.

use super::widgets::ThemePalette;
use egui::{Context, Event, Frame, Id, Pos2, Rect, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportCommand, ViewportId};

/// Sizing passes to allow before showing a window whose content has not settled.
const MAX_HIDDEN_PASSES: u32 = 6;

#[derive(Clone, Copy, Default)]
struct DialogWindow {
    last_root_pass: u64,
    drawn_in_pass: Option<u64>,
    hidden_passes: u32,
    shown: bool,
}

fn state_id(viewport: ViewportId) -> Id {
    Id::new(("mac_dialog_window", viewport))
}

fn load(ctx: &Context, viewport: ViewportId) -> DialogWindow {
    ctx.data(|d| d.get_temp(state_id(viewport))).unwrap_or_default()
}

fn store(ctx: &Context, viewport: ViewportId, state: DialogWindow) {
    ctx.data_mut(|d| d.insert_temp(state_id(viewport), state));
}

fn events_id() -> Id {
    Id::new("mac_dialog_events")
}

fn typing_id() -> Id {
    Id::new("mac_dialog_typing")
}

/// Queues a menu key equivalent for the text field of the focused dialog window.
pub fn queue_event(ctx: &Context, event: Event) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Event>>(events_id()).push(event));
    ctx.request_repaint();
}

/// Whether a text field in the focused dialog window has the keyboard.
pub fn is_typing(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(typing_id())).unwrap_or(false)
}

/// Call when no dialog is open.
pub fn reset(ctx: &Context) {
    ctx.data_mut(|d| {
        d.remove::<Vec<Event>>(events_id());
        d.remove::<bool>(typing_id());
    });
}

/// Runs `contents` inside the native window identified by `key`.
pub fn show<T>(
    ctx: &Context,
    key: impl std::hash::Hash,
    mut contents: impl FnMut(&Context) -> T,
) -> T {
    let viewport = ViewportId::from_hash_of(("dialog", key));
    let pass = ctx.cumulative_pass_nr();
    let mut state = load(ctx, viewport);
    if pass > state.last_root_pass + 4 {
        // The previous window was closed; this one starts hidden again.
        state = DialogWindow::default();
    }
    state.last_root_pass = pass;
    store(ctx, viewport, state);

    // Constant values only: egui re-applies whatever changes between frames.
    let builder = ViewportBuilder::default()
        .with_visible(false)
        .with_inner_size([420.0, 300.0])
        .with_minimize_button(false)
        .with_maximize_button(false);
    ctx.show_viewport_immediate(viewport, builder, |ctx, _class| {
        let focused = ctx.input(|i| i.viewport().focused == Some(true));
        if focused {
            let events = ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Vec<Event>>(events_id())));
            ctx.input_mut(|i| i.events.extend(events));
        }
        let result = contents(ctx);
        if focused {
            let typing = ctx.wants_keyboard_input();
            ctx.data_mut(|d| d.insert_temp(typing_id(), typing));
        }
        result
    })
}

pub enum Sizing {
    /// Fixed width; the window follows the height of its content.
    Fit(f32),
    Resizable { default: Vec2, min: Vec2 },
}

/// Draws one dialog filling its native window. Returns `true` when the user closes it.
pub fn window(
    ctx: &Context,
    palette: &ThemePalette,
    id: Id,
    title: &str,
    sizing: Sizing,
    add_contents: impl FnOnce(&mut Ui, f32, f32),
) -> bool {
    let viewport = ctx.viewport_id();
    let pass = ctx.cumulative_pass_nr();
    let state = load(ctx, viewport);
    if viewport == ViewportId::ROOT || state.drawn_in_pass == Some(pass) {
        // A second dialog on top of the first one gets a window of its own.
        let mut add_contents = Some(add_contents);
        let mut sizing = Some(sizing);
        return show(ctx, id, |ctx| match (add_contents.take(), sizing.take()) {
            (Some(add), Some(sizing)) => {
                let popup_open = ctx.memory(|m| m.any_popup_open());
                let closed = fill_window(ctx, palette, title, sizing, add);
                closed || (!popup_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
            }
            _ => false,
        });
    }
    fill_window(ctx, palette, title, sizing, add_contents)
}

fn fill_window(
    ctx: &Context,
    palette: &ThemePalette,
    title: &str,
    sizing: Sizing,
    add_contents: impl FnOnce(&mut Ui, f32, f32),
) -> bool {
    let viewport = ctx.viewport_id();
    let mut state = load(ctx, viewport);
    state.drawn_in_pass = Some(ctx.cumulative_pass_nr());

    let screen = ctx.screen_rect();
    let monitor = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(Vec2::new(1280.0, 800.0));
    let max_h = (monitor.y - 110.0).max(320.0);

    if state.hidden_passes == 0 && !state.shown {
        ctx.send_viewport_cmd(ViewportCommand::Title(title.to_string()));
        match sizing {
            Sizing::Fit(_) => ctx.send_viewport_cmd(ViewportCommand::Resizable(false)),
            Sizing::Resizable { min, .. } => ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min)),
        }
    }

    let mut wanted = screen.size();
    egui::CentralPanel::default()
        .frame(Frame::new().fill(palette.bg))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let area = match sizing {
                Sizing::Fit(width) => Vec2::new(width, max_h),
                Sizing::Resizable { .. } => screen.size(),
            };
            let used = ui
                .allocate_new_ui(
                    UiBuilder::new().max_rect(Rect::from_min_size(screen.min, area)),
                    |ui| {
                        ui.set_width(area.x);
                        add_contents(ui, area.x, area.y);
                    },
                )
                .response
                .rect;
            match sizing {
                Sizing::Fit(width) => wanted = Vec2::new(width, used.height().ceil().min(max_h)),
                Sizing::Resizable { default, .. } if !state.shown => {
                    wanted = Vec2::new(default.x.min(monitor.x - 40.0), default.y.min(max_h));
                }
                Sizing::Resizable { .. } => {}
            }
        });

    let settled = (wanted - screen.size()).abs().max_elem() < 1.0;
    if !settled {
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(wanted));
        ctx.request_repaint();
    }
    if !state.shown {
        // Centre over the main window while still hidden.
        let parent = ctx.input(|i| i.raw.viewports.get(&ViewportId::ROOT).and_then(|v| v.outer_rect));
        if let Some(parent) = parent {
            let frame = wanted + Vec2::new(0.0, 28.0);
            let pos = parent.center() - frame * 0.5;
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(pos.x, pos.y.max(30.0))));
        }
        state.hidden_passes += 1;
        if (settled && state.hidden_passes > 1) || state.hidden_passes >= MAX_HIDDEN_PASSES {
            state.shown = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }
    store(ctx, viewport, state);

    ctx.input(|i| i.viewport().close_requested())
}
