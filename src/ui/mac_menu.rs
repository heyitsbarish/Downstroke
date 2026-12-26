//! Native macOS menu bar (NSMenu via `muda`), replacing the in-window egui menus.
//!
//! Command-key shortcuts are registered as real key equivalents so they show in
//! the menus the way they do in Logic Pro and other Mac apps. AppKit handles
//! those keys before egui sees them, so every command is routed back into
//! `RabitApp::run_menu_cmd` (or re-injected into a focused text field).

use muda::accelerator::Accelerator;
use muda::{
    AboutMetadata, CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem,
    PredefinedMenuItem, Submenu,
};
use crate::model::STRING_EFFECTS;
use crate::ui::dialogs::TrackEffectFocus;
use std::collections::HashMap;
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuCmd {
    About,
    Settings,
    Quit,
    NewSong,
    Open,
    OpenRecent(usize),
    ClearRecent,
    CloseTab,
    Save,
    SaveAs,
    SaveAll,
    ImportMidiNew,
    ImportMidiCurrent,
    ExportMidi,
    ExportMusicXml,
    ExportText,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Clear,
    ClearTrackEffects,
    SelectAllTracks,
    ShiftNotesLeft,
    ShiftNotesRight,
    ShiftNotesLeftAll,
    ShiftNotesRightAll,
    ShiftBarLinesLeft,
    ShiftBarLinesRight,
    ShiftNotesAndBarsLeft,
    ShiftNotesAndBarsRight,
    MoveNoteUp,
    MoveNoteDown,
    IncrementNote,
    DecrementNote,
    OctaveUp,
    OctaveDown,
    DuplicateBar,
    CopyBarIntoNext,
    FadeSlide,
    ChordScaleHelper,
    Skills,
    GoToBar,
    TitleComments,
    Tempo,
    AddBars,
    RecreateBarLines,
    RemoveUnusedBars,
    ToggleBarLine,
    ToggleStaffBreak,
    ToggleOpenRepeat,
    RepeatClose,
    CreateAtr,
    RemoveAtr,
    TimeAtCursor,
    TrackProperties,
    TrackEffects,
    TrackEffect(TrackEffectFocus),
    StrokeDown,
    StrokeUp,
    StringEffect(u8),
    MutedString,
    StopString,
    AddTrack,
    MoveTracks,
    MergeTracks,
    PlayAll,
    PlayTrack,
    Stop,
    ToggleMetronome,
    ToggleRewindOnStop,
    TogglePlayRepeats,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleToolbarLabels,
    ToggleBeatLines,
    ToggleWindowMenus,
    NextTab,
    PrevTab,
    KeyboardShortcuts,
    SampleSongs,
    UserGuide,
}

impl MenuCmd {
    /// When an egui text field has keyboard focus, these commands' key equivalents
    /// are re-delivered to it (AppKit consumed the original key press for the menu).
    pub fn text_field_event(self, clipboard: impl FnOnce() -> Option<String>) -> Option<egui::Event> {
        use egui::{Event, Key, Modifiers};
        let key = |key: Key, modifiers: Modifiers| {
            Some(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            })
        };
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        match self {
            MenuCmd::Cut => Some(Event::Cut),
            MenuCmd::Copy => Some(Event::Copy),
            MenuCmd::Paste => clipboard().map(Event::Paste),
            MenuCmd::Undo => key(Key::Z, cmd),
            MenuCmd::Redo => key(Key::Z, cmd_shift),
            MenuCmd::TrackProperties => key(Key::A, cmd),
            MenuCmd::MoveNoteUp => key(Key::ArrowUp, cmd),
            MenuCmd::MoveNoteDown => key(Key::ArrowDown, cmd),
            MenuCmd::IncrementNote => key(Key::ArrowUp, Modifiers::ALT),
            MenuCmd::DecrementNote => key(Key::ArrowDown, Modifiers::ALT),
            MenuCmd::ClearTrackEffects => key(Key::Backspace, cmd),
            // Control-key editing shortcuts in text fields.
            MenuCmd::ToggleOpenRepeat => key(Key::E, Modifiers::CTRL),
            MenuCmd::CreateAtr => key(Key::W, Modifiers::CTRL),
            MenuCmd::StrokeDown => key(Key::D, Modifiers::CTRL),
            MenuCmd::StrokeUp => key(Key::U, Modifiers::CTRL),
            MenuCmd::TrackEffect(TrackEffectFocus::Volume) => key(Key::H, Modifiers::CTRL),
            _ => None,
        }
    }

    pub fn is_text_editing(self) -> bool {
        self.text_field_event(|| Some(String::new())).is_some()
    }

    /// Commands that still make sense while a modal dialog is showing.
    pub fn allowed_with_dialog(self) -> bool {
        matches!(
            self,
            MenuCmd::Quit
                | MenuCmd::ToggleMetronome
                | MenuCmd::ToggleRewindOnStop
                | MenuCmd::TogglePlayRepeats
                | MenuCmd::ToggleToolbarLabels
                | MenuCmd::ToggleWindowMenus
                | MenuCmd::Stop
                | MenuCmd::UserGuide
        )
    }
}

/// Live state the menu mirrors (enabled / checked items).
pub struct MenuState {
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_select_all_tracks: bool,
    pub can_fade_slide: bool,
    pub has_selection: bool,
    pub can_remove_atr: bool,
    pub can_merge_tracks: bool,
    pub multiple_tabs: bool,
    pub is_playing: bool,
    pub metronome: bool,
    pub rewind_on_stop: bool,
    pub play_repeats: bool,
    pub toolbar_labels: bool,
    pub beat_lines: bool,
    pub window_menus: bool,
    /// Bar line before the cursor exists / carries an open repeat.
    pub open_repeat: Option<bool>,
    /// Bar line after the cursor exists / carries a close repeat.
    pub close_repeat: Option<bool>,
}

impl MenuState {
    /// Whether a command can run right now.
    pub fn enabled(&self, cmd: MenuCmd) -> bool {
        use MenuCmd as C;
        match cmd {
            C::Undo => self.can_undo,
            C::Redo => self.can_redo,
            C::Cut | C::Copy => self.can_copy,
            C::Paste => self.can_paste,
            C::SelectAllTracks => self.can_select_all_tracks,
            C::FadeSlide => self.can_fade_slide,
            C::CreateAtr => self.has_selection,
            C::RemoveAtr => self.can_remove_atr,
            C::SaveAll | C::NextTab | C::PrevTab => self.multiple_tabs,
            C::MergeTracks => self.can_merge_tracks,
            C::Stop => self.is_playing,
            C::ToggleOpenRepeat => self.open_repeat.is_some(),
            C::RepeatClose => self.close_repeat.is_some(),
            _ => true,
        }
    }

    /// Tick state of a check item.
    pub fn checked(&self, cmd: MenuCmd) -> bool {
        use MenuCmd as C;
        match cmd {
            C::ToggleMetronome => self.metronome,
            C::ToggleRewindOnStop => self.rewind_on_stop,
            C::TogglePlayRepeats => self.play_repeats,
            C::ToggleToolbarLabels => self.toolbar_labels,
            C::ToggleBeatLines => self.beat_lines,
            C::ToggleWindowMenus => self.window_menus,
            C::ToggleOpenRepeat => self.open_repeat == Some(true),
            C::RepeatClose => self.close_repeat == Some(true),
            _ => false,
        }
    }
}

pub struct NativeMenu {
    _menu: Menu,
    rx: mpsc::Receiver<MenuId>,
    ids: HashMap<MenuId, MenuCmd>,
    items: HashMap<MenuCmd, MenuItem>,
    checks: HashMap<MenuCmd, CheckMenuItem>,
    recent_sub: Submenu,
    recent_items: Vec<Box<dyn IsMenuItem>>,
    recent_snapshot: Option<Vec<String>>,
    enabled_cache: HashMap<MenuCmd, bool>,
    checked_cache: HashMap<MenuCmd, bool>,
}

struct Builder {
    next: u32,
    ids: HashMap<MenuId, MenuCmd>,
    items: HashMap<MenuCmd, MenuItem>,
    checks: HashMap<MenuCmd, CheckMenuItem>,
}

fn accel(s: &str) -> Option<Accelerator> {
    let parsed = s.parse::<Accelerator>();
    debug_assert!(parsed.is_ok(), "bad accelerator {s}");
    parsed.ok()
}

impl Builder {
    fn id(&mut self, cmd: MenuCmd) -> MenuId {
        self.next += 1;
        let id = MenuId::new(format!("rabit.{}", self.next));
        self.ids.insert(id.clone(), cmd);
        id
    }

    fn item(&mut self, cmd: MenuCmd, text: &str, shortcut: Option<&str>) -> MenuItem {
        let id = self.id(cmd);
        let item = MenuItem::with_id(id, escape_amp(text), true, shortcut.and_then(accel));
        self.items.insert(cmd, item.clone());
        item
    }

    fn check(&mut self, cmd: MenuCmd, text: &str, shortcut: Option<&str>) -> CheckMenuItem {
        let id = self.id(cmd);
        let item = CheckMenuItem::with_id(id, escape_amp(text), true, false, shortcut.and_then(accel));
        self.checks.insert(cmd, item.clone());
        item
    }
}

/// muda treats `&` as a mnemonic marker; `&&` displays a literal ampersand.
fn escape_amp(text: &str) -> String {
    text.replace('&', "&&")
}

fn sep() -> PredefinedMenuItem {
    PredefinedMenuItem::separator()
}

/// One entry in an app menu. Shared by the native menu bar and the optional
/// in-window menu strip.
pub enum Node {
    Item(MenuCmd, &'static str, Option<&'static str>),
    Check(MenuCmd, &'static str, Option<&'static str>),
    Sep,
    Sub(&'static str, Vec<Node>),
    /// File ▸ Open Recent (built from the recent-files list).
    Recent,
    /// View ▸ Enter Full Screen (system item; native menu only).
    Fullscreen,
}

pub struct TopMenu {
    pub title: &'static str,
    pub nodes: Vec<Node>,
}

/// The app's own menus (everything except the Rabit and Window menus).
pub fn app_menus() -> Vec<TopMenu> {
    use MenuCmd as C;
    use Node::*;
    use TrackEffectFocus as Fx;
    vec![
        TopMenu {
            title: "File",
            nodes: vec![
                Item(C::NewSong, "New Song…", Some("Cmd+N")),
                Item(C::Open, "Open…", Some("Cmd+O")),
                Recent,
                Sep,
                Item(C::CloseTab, "Close Tab", Some("Cmd+W")),
                Item(C::Save, "Save", Some("Cmd+S")),
                Item(C::SaveAs, "Save As…", Some("Cmd+Shift+S")),
                Item(C::SaveAll, "Save All…", Some("Cmd+Alt+S")),
                Sep,
                Sub(
                    "Import MIDI",
                    vec![
                        Item(C::ImportMidiNew, "As New Song…", Some("Cmd+Shift+I")),
                        Item(C::ImportMidiCurrent, "Into Current Song…", None),
                    ],
                ),
                Sub(
                    "Export",
                    vec![
                        Item(C::ExportMidi, "Standard MIDI File (.mid)…", Some("Cmd+E")),
                        Item(C::ExportMusicXml, "MusicXML (.musicxml)…", None),
                        Item(C::ExportText, "ASCII Tab (.txt)…", None),
                    ],
                ),
            ],
        },
        TopMenu {
            title: "Edit",
            nodes: vec![
                Item(C::Undo, "Undo", Some("Cmd+Z")),
                Item(C::Redo, "Redo", Some("Cmd+Shift+Z")),
                Sep,
                Item(C::Cut, "Cut", Some("Cmd+X")),
                Item(C::Copy, "Copy", Some("Cmd+C")),
                Item(C::Paste, "Paste", Some("Cmd+V")),
                Item(C::Clear, "Clear", None),
                Item(C::ClearTrackEffects, "Clear Track Effects", Some("Cmd+Backspace")),
                Sep,
                Item(C::SelectAllTracks, "Extend Selection to All Tracks", None),
                Sep,
                Sub(
                    "Shift",
                    vec![
                        Item(C::ShiftNotesLeft, "Shift Notes Left", None),
                        Item(C::ShiftNotesRight, "Shift Notes Right", None),
                        Sep,
                        Item(C::ShiftNotesLeftAll, "Shift Notes Left on All Tracks", None),
                        Item(C::ShiftNotesRightAll, "Shift Notes Right on All Tracks", None),
                        Sep,
                        Item(C::ShiftBarLinesLeft, "Shift Bar Lines Left", None),
                        Item(C::ShiftBarLinesRight, "Shift Bar Lines Right", None),
                        Sep,
                        Item(C::ShiftNotesAndBarsLeft, "Shift Notes and Bar Lines Left", Some("Cmd+Alt+Left")),
                        Item(C::ShiftNotesAndBarsRight, "Shift Notes and Bar Lines Right", Some("Cmd+Alt+Right")),
                    ],
                ),
                Sub(
                    "Modify Notes",
                    vec![
                        Item(C::MoveNoteUp, "Move Up a String", Some("Cmd+Up")),
                        Item(C::MoveNoteDown, "Move Down a String", Some("Cmd+Down")),
                        Sep,
                        Item(C::IncrementNote, "Raise One Fret", Some("Alt+Up")),
                        Item(C::DecrementNote, "Lower One Fret", Some("Alt+Down")),
                        Sep,
                        Item(C::OctaveUp, "Raise One Octave", Some("Cmd+Alt+Up")),
                        Item(C::OctaveDown, "Lower One Octave", Some("Cmd+Alt+Down")),
                    ],
                ),
                Sep,
                Item(C::DuplicateBar, "Duplicate Current Bar", Some("Cmd+D")),
                Item(C::CopyBarIntoNext, "Copy Bar Into Next Bar", Some("Cmd+Shift+D")),
                Item(C::FadeSlide, "Fade/Slide Effect…", None),
                Item(C::ChordScaleHelper, "Chord / Scale Helper…", None),
                Item(C::Skills, "Skills…", None),
                Sep,
                Item(C::GoToBar, "Go to Bar…", Some("Cmd+G")),
            ],
        },
        TopMenu {
            title: "Create",
            nodes: vec![
                Item(C::ToggleBarLine, "Bar Line", None),
                Item(C::ToggleStaffBreak, "Double Bar / Staff Break", Some("Cmd+B")),
                Check(C::ToggleOpenRepeat, "Open Repeat", Some("Ctrl+E")),
                Check(C::RepeatClose, "Close Repeat…", Some("Ctrl+R")),
                Sep,
                Item(C::MutedString, "Muted String", None),
                Item(C::StopString, "Stop String", None),
                Sub(
                    "Note Effect",
                    STRING_EFFECTS
                        .iter()
                        .map(|e| Item(C::StringEffect(e.code), e.label, None))
                        .collect(),
                ),
                Sep,
                Item(C::TrackEffects, "Track Effects at Cursor…", None),
                Sub(
                    "Track Effect",
                    vec![
                        Item(C::TrackEffect(Fx::Tempo), "Tempo…", Some("Ctrl+T")),
                        Item(C::TrackEffect(Fx::Instrument), "Instrument…", Some("Ctrl+I")),
                        Item(C::TrackEffect(Fx::Volume), "Volume (Velocity)…", Some("Ctrl+H")),
                        Item(C::TrackEffect(Fx::ExtCc7), "Track Volume…", None),
                        Item(C::TrackEffect(Fx::ExtCc11), "Expression…", None),
                        Sep,
                        Item(C::TrackEffect(Fx::Pan), "Pan…", None),
                        Item(C::TrackEffect(Fx::PitchBend), "Pitch Bend…", None),
                        Item(C::TrackEffect(Fx::Modulation), "Modulation…", None),
                        Item(C::TrackEffect(Fx::Reverb), "Reverb…", None),
                        Item(C::TrackEffect(Fx::Chorus), "Chorus…", None),
                        Item(C::TrackEffect(Fx::ExtDelay), "Delay…", None),
                        Sep,
                        Item(C::TrackEffect(Fx::ExtTitle), "Track Title…", None),
                        Item(C::TrackEffect(Fx::ExtColor), "Track Color…", None),
                        Sep,
                        Item(C::StrokeDown, "Stroke Down", Some("Ctrl+D")),
                        Item(C::StrokeUp, "Stroke Up", Some("Ctrl+U")),
                    ],
                ),
                Sep,
                Item(C::CreateAtr, "Alternate-Time Region…", Some("Ctrl+W")),
                Item(C::RemoveAtr, "Remove Alternate-Time Region", None),
            ],
        },
        TopMenu {
            title: "Song",
            nodes: vec![
                Item(C::TitleComments, "Song Info & Sections…", Some("Ctrl+L")),
                Item(C::Tempo, "Tempo & Tap Tempo…", Some("Cmd+Shift+T")),
                Sep,
                Item(C::AddBars, "Add Bars…", None),
                Item(C::RecreateBarLines, "Recreate Bar Lines…", None),
                Item(C::RemoveUnusedBars, "Remove Unused Bars…", None),
                Sep,
                Item(C::TimeAtCursor, "Time at Cursor…", Some("Cmd+I")),
            ],
        },
        TopMenu {
            title: "Track",
            nodes: vec![
                Item(C::TrackProperties, "Track Properties…", Some("Cmd+A")),
                Sep,
                Item(C::AddTrack, "New Track…", Some("Cmd+Alt+N")),
                Item(C::MoveTracks, "Move / Delete Tracks…", None),
                Item(C::MergeTracks, "Merge Tracks…", None),
            ],
        },
        TopMenu {
            title: "Transport",
            nodes: vec![
                Item(C::PlayAll, "Play All Tracks", Some("Cmd+Enter")),
                Item(C::PlayTrack, "Play Current Track", Some("Cmd+Shift+Enter")),
                Item(C::Stop, "Stop", Some("Cmd+Period")),
                Sep,
                Check(C::ToggleMetronome, "Metronome Click", Some("Cmd+K")),
                Check(C::TogglePlayRepeats, "Play Repeats", None),
                Check(C::ToggleRewindOnStop, "Return to Start on Stop", None),
            ],
        },
        TopMenu {
            title: "View",
            nodes: vec![
                Item(C::ZoomIn, "Zoom In", Some("Cmd+Equal")),
                Item(C::ZoomOut, "Zoom Out", Some("Cmd+Minus")),
                Item(C::ZoomReset, "Actual Size", Some("Cmd+0")),
                Sep,
                Check(C::ToggleBeatLines, "Show Beat Lines", None),
                Check(C::ToggleToolbarLabels, "Show Control Bar Labels", None),
                Check(C::ToggleWindowMenus, "Show Menus in Window", None),
                Sep,
                Fullscreen,
            ],
        },
        TopMenu {
            title: "Help",
            nodes: vec![
                Item(C::UserGuide, "Downstroke User Guide", None),
                Item(C::KeyboardShortcuts, "Keyboard Shortcuts & Effects", Some("Cmd+Slash")),
                Sep,
                Item(C::SampleSongs, "Sample Songs…", None),
            ],
        },
    ]
}

fn append_nodes(b: &mut Builder, sub: &Submenu, nodes: &[Node], recent_sub: &Submenu) {
    for node in nodes {
        let res = match node {
            Node::Item(cmd, text, sc) => sub.append(&b.item(*cmd, text, *sc)),
            Node::Check(cmd, text, sc) => sub.append(&b.check(*cmd, text, *sc)),
            Node::Sep => sub.append(&sep()),
            Node::Sub(title, children) => {
                let child = Submenu::new(*title, true);
                append_nodes(b, &child, children, recent_sub);
                sub.append(&child)
            }
            Node::Recent => sub.append(recent_sub),
            Node::Fullscreen => sub.append(&PredefinedMenuItem::fullscreen(None)),
        };
        res.expect("menu item");
    }
}

/// "Cmd+Shift+Z" → "⇧⌘Z", the way macOS menus show key equivalents.
pub fn shortcut_glyphs(accel: &str) -> String {
    let parts: Vec<&str> = accel.split('+').collect();
    let (mods, key) = parts.split_at(parts.len() - 1);
    let mut out = String::new();
    for (name, glyph) in [("Ctrl", "⌃"), ("Alt", "⌥"), ("Shift", "⇧"), ("Cmd", "⌘")] {
        if mods.contains(&name) {
            out.push_str(glyph);
        }
    }
    out.push_str(match key[0] {
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Equal" => "=",
        "Minus" => "-",
        "Backspace" => "⌫",
        "Enter" => "↩",
        "Tab" => "⇥",
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        k => k,
    });
    out
}

/// muda registers "Enter" as the number pad's Enter key, which laptops don't have.
/// Switch those menu items to the main Return key (shown as ↩).
fn use_return_key_equivalents() {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    unsafe fn walk(menu: &AnyObject) {
        let count: isize = msg_send![menu, numberOfItems];
        for i in 0..count {
            let item: Option<Retained<AnyObject>> = msg_send![menu, itemAtIndex: i];
            let Some(item) = item else { continue };
            let key: Retained<NSString> = msg_send![&*item, keyEquivalent];
            if key.to_string() == "\u{3}" {
                let _: () = msg_send![&*item, setKeyEquivalent: &*NSString::from_str("\r")];
            }
            let sub: Option<Retained<AnyObject>> = msg_send![&*item, submenu];
            if let Some(sub) = sub {
                walk(&sub);
            }
        }
    }
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let menu: Option<Retained<AnyObject>> = msg_send![&*app, mainMenu];
        if let Some(menu) = menu {
            walk(&menu);
        }
    }
}

impl NativeMenu {
    pub fn install(ctx: &egui::Context) -> Self {
        use MenuCmd as C;
        let mut b = Builder {
            next: 0,
            ids: HashMap::new(),
            items: HashMap::new(),
            checks: HashMap::new(),
        };

        let app_menu = Submenu::with_items(
            "Downstroke",
            true,
            &[
                &b.item(C::About, "About Downstroke", None),
                &sep(),
                &b.item(C::Settings, "Settings…", Some("Cmd+Comma")),
                &sep(),
                &PredefinedMenuItem::services(None),
                &sep(),
                &PredefinedMenuItem::hide(Some("Hide Downstroke")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &sep(),
                &b.item(C::Quit, "Quit Downstroke", Some("Cmd+Q")),
            ],
        )
        .expect("app menu");

        // App-level menus come from the shared spec, so the in-window strip and
        // the native menu bar always list the same commands and shortcuts.
        let recent_sub = Submenu::new("Open Recent", true);
        let mut tops: Vec<(&'static str, Submenu)> = Vec::new();
        for top in app_menus() {
            let sub = Submenu::new(top.title, true);
            append_nodes(&mut b, &sub, &top.nodes, &recent_sub);
            tops.push((top.title, sub));
        }

        let window_menu = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(Some("Zoom")),
                &sep(),
                &b.item(C::NextTab, "Show Next Tab", Some("Ctrl+Tab")),
                &b.item(C::PrevTab, "Show Previous Tab", Some("Ctrl+Shift+Tab")),
                &sep(),
                &PredefinedMenuItem::bring_all_to_front(None),
            ],
        )
        .expect("window menu");

        let menu = Menu::new();
        menu.append(&app_menu).expect("app menu");
        let mut help_menu = None;
        for (title, sub) in &tops {
            if *title == "Help" {
                menu.append(&window_menu).expect("window menu");
                help_menu = Some(sub.clone());
            }
            menu.append(sub).expect("menu");
        }
        menu.init_for_nsapp();
        use_return_key_equivalents();
        window_menu.set_as_windows_menu_for_nsapp();
        if let Some(help) = &help_menu {
            help.set_as_help_menu_for_nsapp();
        }
        let _ = AboutMetadata::default();

        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = tx.send(event.id);
            repaint_ctx.request_repaint();
        }));

        Self {
            _menu: menu,
            rx,
            ids: b.ids,
            items: b.items,
            checks: b.checks,
            recent_sub,
            recent_items: Vec::new(),
            recent_snapshot: None,
            enabled_cache: HashMap::new(),
            checked_cache: HashMap::new(),
        }
    }

    pub fn drain(&mut self) -> Vec<MenuCmd> {
        let mut out = Vec::new();
        while let Ok(id) = self.rx.try_recv() {
            if let Some(cmd) = self.ids.get(&id) {
                // AppKit flips a check item's tick on click; resync it from
                // app state even when that state did not change.
                self.checked_cache.remove(cmd);
                out.push(*cmd);
            }
        }
        out
    }

    fn set_enabled(&mut self, cmd: MenuCmd, enabled: bool) {
        if self.enabled_cache.get(&cmd) == Some(&enabled) {
            return;
        }
        if let Some(item) = self.items.get(&cmd) {
            item.set_enabled(enabled);
        }
        if let Some(item) = self.checks.get(&cmd) {
            item.set_enabled(enabled);
        }
        self.enabled_cache.insert(cmd, enabled);
    }

    fn set_checked(&mut self, cmd: MenuCmd, checked: bool) {
        if self.checked_cache.get(&cmd) == Some(&checked) {
            return;
        }
        if let Some(item) = self.checks.get(&cmd) {
            item.set_checked(checked);
        }
        self.checked_cache.insert(cmd, checked);
    }

    pub fn sync(&mut self, st: &MenuState, recent: &[String]) {
        use MenuCmd as C;
        // Undo/Redo/Cut/Copy/Paste stay enabled so their key equivalents still
        // reach focused text fields; the editor ignores them when not applicable.
        let cmds: Vec<MenuCmd> = self.items.keys().copied().collect();
        for cmd in cmds {
            if !matches!(cmd, C::Undo | C::Redo | C::Cut | C::Copy | C::Paste) {
                self.set_enabled(cmd, st.enabled(cmd));
            }
        }
        let checks: Vec<MenuCmd> = self.checks.keys().copied().collect();
        for cmd in checks {
            self.set_enabled(cmd, st.enabled(cmd));
            self.set_checked(cmd, st.checked(cmd));
        }

        if self.recent_snapshot.as_deref() != Some(recent) {
            self.rebuild_recent(recent);
        }
    }

    fn rebuild_recent(&mut self, recent: &[String]) {
        for old in self.recent_items.drain(..) {
            let _ = self.recent_sub.remove(old.as_ref());
        }
        self.ids
            .retain(|_, c| !matches!(c, MenuCmd::OpenRecent(_) | MenuCmd::ClearRecent));

        let mut new_items: Vec<Box<dyn IsMenuItem>> = Vec::new();
        for (idx, path_str) in recent.iter().enumerate() {
            let p = std::path::Path::new(path_str);
            let fname = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path_str.clone());
            let id = MenuId::new(format!("rabit.recent.{idx}"));
            self.ids.insert(id.clone(), MenuCmd::OpenRecent(idx));
            new_items.push(Box::new(MenuItem::with_id(id, escape_amp(&fname), true, None)));
        }
        if recent.is_empty() {
            new_items.push(Box::new(MenuItem::new("No Recent Files", false, None)));
        } else {
            new_items.push(Box::new(PredefinedMenuItem::separator()));
            let id = MenuId::new("rabit.recent.clear");
            self.ids.insert(id.clone(), MenuCmd::ClearRecent);
            new_items.push(Box::new(MenuItem::with_id(id, "Clear Menu", true, None)));
        }
        for item in &new_items {
            let _ = self.recent_sub.append(item.as_ref());
        }
        self.recent_items = new_items;
        self.recent_snapshot = Some(recent.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(nodes: &[Node], out: &mut Vec<(MenuCmd, Option<&'static str>)>) {
        for node in nodes {
            match node {
                Node::Item(cmd, _, sc) | Node::Check(cmd, _, sc) => out.push((*cmd, *sc)),
                Node::Sub(_, children) => collect(children, out),
                _ => {}
            }
        }
    }

    /// Every shortcut parses, and no shortcut or command appears twice.
    #[test]
    fn menu_shortcuts_are_valid_and_unique() {
        let mut items = Vec::new();
        for top in app_menus() {
            collect(&top.nodes, &mut items);
        }
        let mut cmds = std::collections::HashSet::new();
        // Keys used by the Downstroke and Window menus, including the system's own.
        let mut keys: std::collections::HashSet<&str> =
            ["Cmd+Comma", "Cmd+Q", "Cmd+H", "Cmd+M", "Ctrl+Tab", "Ctrl+Shift+Tab"].into();
        for (cmd, sc) in items {
            assert!(cmds.insert(cmd), "{cmd:?} is in two menus");
            if let Some(sc) = sc {
                assert!(sc.parse::<Accelerator>().is_ok(), "{sc}");
                assert!(keys.insert(sc), "{sc} is used twice");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Command dispatch
// ---------------------------------------------------------------------------

use super::{default_midi_export_name, default_musicxml_export_name, RabitApp};
use crate::model::track_instrument_name;
use crate::musicxml_export::{suggest_track_mode, MusicXmlClef};
use crate::tbt::export_ascii_text;
use crate::model::{MUTED_STRING, STOPPED_STRING};
use crate::ui::dialogs::{ActiveDialog, HelperTab, OptionsTab, SkillsDialogState};

impl RabitApp {
    pub(super) fn menu_state(&self) -> MenuState {
        let ed = self.current_editor();
        let sel_len = ed
            .selection
            .map_or(0, |s| s.end_space.saturating_sub(s.start_space) + 1);
        MenuState {
            can_undo: !ed.undo_stack.is_empty(),
            can_redo: !ed.redo_stack.is_empty(),
            can_copy: ed.has_copyable_content(),
            can_paste: ed.has_valid_clipboard(),
            can_select_all_tracks: ed.selection.is_some() && !ed.select_all_tracks,
            can_fade_slide: sel_len >= 3,
            has_selection: ed.selection.is_some(),
            can_remove_atr: ed.can_remove_atr(),
            can_merge_tracks: ed.song.tracks.len() >= 2,
            multiple_tabs: self.tabs.len() > 1,
            is_playing: self.midi.is_playing(),
            metronome: self.options.metronome_enabled,
            rewind_on_stop: self.options.rewind_on_stop,
            play_repeats: !ed.ignore_repeats_on_playback,
            toolbar_labels: self.options.display_toolbar_labels,
            beat_lines: self.options.active_show_subdivision_lines(),
            window_menus: self.options.show_window_menus,
            open_repeat: ed.cursor_open_repeat_bar().map(|(_, on)| on),
            close_repeat: ed.cursor_close_repeat_bar().map(|(_, on, _)| on),
        }
    }

    /// Drains native menu events, then refreshes enabled/checked state.
    pub(super) fn process_native_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.native_menu.as_mut() else {
            return;
        };
        let cmds = menu.drain();
        for cmd in cmds {
            // Dialogs are windows of their own: ⌘W closes them, and editing keys go to them.
            if !matches!(self.dialog, ActiveDialog::None) {
                if cmd == MenuCmd::CloseTab {
                    self.dialog = ActiveDialog::None;
                    continue;
                }
                if super::mac_dialog::is_typing(ctx) && cmd.is_text_editing() {
                    if let Some(ev) = cmd.text_field_event(crate::ipc::read_clipboard_text_os) {
                        super::mac_dialog::queue_event(ctx, ev);
                    }
                    continue;
                }
            }
            if ctx.wants_keyboard_input() && cmd.is_text_editing() {
                if let Some(ev) = cmd.text_field_event(crate::ipc::read_clipboard_text_os) {
                    ctx.input_mut(|i| i.events.push(ev));
                }
                continue;
            }
            let dialog_open = !matches!(self.dialog, ActiveDialog::None);
            if dialog_open && !cmd.allowed_with_dialog() {
                continue;
            }
            self.run_menu_cmd(cmd, ctx);
        }
        let st = self.menu_state();
        let recent = self.options.recent_files.clone();
        if let Some(menu) = self.native_menu.as_mut() {
            menu.sync(&st, &recent);
        }
    }

    fn open_options(&mut self, tab: OptionsTab) {
        self.dialog = ActiveDialog::Options {
            tab,
            draft: self.options.clone(),
            new_theme_name: String::new(),
        };
    }

    pub(super) fn run_menu_cmd(&mut self, cmd: MenuCmd, ctx: &egui::Context) {
        use MenuCmd as C;
        match cmd {
            C::About | C::Settings => self.open_options(OptionsTab::General),
            C::SampleSongs => self.open_options(OptionsTab::Songs),
            C::Quit => self.request_exit(ctx),
            C::NewSong => {
                self.dialog = ActiveDialog::NewSong {
                    spaces_per_bar: 16,
                    num_bars: 8,
                    tempo: 120,
                };
            }
            C::Open => self.open_tbt_dialog(),
            C::OpenRecent(idx) => {
                if let Some(p) = self.options.recent_files.get(idx).cloned() {
                    self.open_path(std::path::PathBuf::from(p));
                }
            }
            C::ClearRecent => {
                self.options.recent_files.clear();
                self.options.save();
            }
            C::CloseTab => {
                if self.tabs.len() > 1 {
                    self.request_close_tab(self.active_tab);
                } else {
                    self.request_exit(ctx);
                }
            }
            C::Save => self.save_tbt(false),
            C::SaveAs => self.save_tbt(true),
            C::SaveAll => {
                if self.tabs.len() > 1 {
                    self.dialog = ActiveDialog::ConfirmSaveAll {
                        count: self.tabs.len(),
                    };
                } else {
                    self.save_tbt(false);
                }
            }
            C::ImportMidiNew => self.import_midi_as_new_song(),
            C::ImportMidiCurrent => self.import_midi_to_current_song(),
            C::ExportMidi => {
                let default_file_name = default_midi_export_name(self.current_doc());
                let song = &self.current_editor().song;
                let ch_map = song.compute_midi_channel_map();
                let track_names = song
                    .tracks
                    .iter()
                    .enumerate()
                    .map(|(i, tr)| {
                        let title = tr.ext_title.as_deref().map(str::trim).filter(|s| !s.is_empty());
                        let is_ch10 = ch_map.get(i).copied() == Some(9);
                        title.unwrap_or_else(|| track_instrument_name(tr, is_ch10)).to_string()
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
            }
            C::ExportMusicXml => {
                let default_file_name = default_musicxml_export_name(self.current_doc());
                let song = &self.current_editor().song;
                let ch_map = song.compute_midi_channel_map();
                let track_modes: Vec<_> = song
                    .tracks
                    .iter()
                    .enumerate()
                    .map(|(i, tr)| suggest_track_mode(tr, ch_map.get(i).copied() == Some(9)))
                    .collect();
                let track_count = track_modes.len();
                self.dialog = ActiveDialog::ExportMusicXml {
                    selected_tracks: vec![true; track_count],
                    include_muted: true,
                    include_repeats: true,
                    default_file_name,
                    track_modes,
                    track_clefs: vec![MusicXmlClef::Auto; track_count],
                    track_octave_shifts: vec![0; track_count],
                };
            }
            C::ExportText => {
                let indices: Vec<usize> = (0..self.current_editor().song.tracks.len()).collect();
                let preview = export_ascii_text(&self.current_editor().song, 80, true, &indices);
                self.dialog = ActiveDialog::ExportText {
                    all_tracks: true,
                    line_width: 80,
                    break_at_bar: true,
                    preview,
                };
            }
            C::Undo => {
                self.current_editor_mut().undo();
            }
            C::Redo => {
                self.current_editor_mut().redo();
            }
            C::Cut => self.current_editor_mut().copy(true),
            C::Copy => self.current_editor_mut().copy(false),
            C::Paste => self.trigger_paste(),
            C::Clear => self.current_editor_mut().clear_at_cursor_or_selection(false),
            C::ClearTrackEffects => self
                .current_editor_mut()
                .clear_track_effects_at_cursor_or_selection(),
            C::SelectAllTracks => {
                let ed = self.current_editor_mut();
                if ed.selection.is_some() {
                    ed.select_all_tracks = true;
                    ed.status_notice = Some("Selection Mode: All Tracks".to_string());
                }
            }
            C::ShiftNotesLeft => self.try_shift_notes(false, -1),
            C::ShiftNotesRight => self.try_shift_notes(false, 1),
            C::ShiftNotesLeftAll => self.try_shift_notes(true, -1),
            C::ShiftNotesRightAll => self.try_shift_notes(true, 1),
            C::ShiftBarLinesLeft => self.current_editor_mut().shift_bar_lines(-1),
            C::ShiftBarLinesRight => self.current_editor_mut().shift_bar_lines(1),
            C::ShiftNotesAndBarsLeft => self.try_shift_notes_and_bars(-1),
            C::ShiftNotesAndBarsRight => self.try_shift_notes_and_bars(1),
            C::MoveNoteUp => {
                self.current_editor_mut().move_note_vertical(-1);
            }
            C::MoveNoteDown => {
                self.current_editor_mut().move_note_vertical(1);
            }
            C::IncrementNote => {
                self.current_editor_mut().adjust_notes_semitones(1);
            }
            C::DecrementNote => {
                self.current_editor_mut().adjust_notes_semitones(-1);
            }
            C::OctaveUp => {
                self.current_editor_mut().adjust_notes_semitones(12);
            }
            C::OctaveDown => {
                self.current_editor_mut().adjust_notes_semitones(-12);
            }
            C::DuplicateBar => self.current_editor_mut().duplicate_current_bar(),
            C::CopyBarIntoNext => self.current_editor_mut().paste_bar_into_next(),
            C::FadeSlide => self.open_fade_slide_dialog(),
            C::ChordScaleHelper => {
                let start_vs = self.current_editor().cursor.visual_string.max(0) as usize;
                self.dialog = ActiveDialog::ChordScaleHelper {
                    tab: HelperTab::Chord,
                    root_fret: 0,
                    chord_idx: 0,
                    scale_idx: 2,
                    start_visual_str: start_vs,
                    step_spaces: 2,
                };
            }
            C::GoToBar => self.dialog = ActiveDialog::GoToBar { bar: 1 },
            C::TitleComments => self.open_title_comments_dialog(),
            C::Tempo => {
                self.dialog = ActiveDialog::Tempo {
                    bpm: self.current_editor().song.initial_tempo.clamp(30, 500),
                    apply_initial: true,
                    last_tap: None,
                    tap_intervals: Vec::new(),
                };
            }
            C::AddBars => {
                self.dialog = ActiveDialog::AddBars {
                    num_bars: 4,
                    spaces_per_bar: 16,
                    at_end: true,
                };
            }
            C::RecreateBarLines => {
                self.dialog = ActiveDialog::RecreateBarLines { spaces_per_bar: 16 };
            }
            C::ToggleBarLine => self.current_editor_mut().toggle_barline_at_cursor(),
            C::ToggleStaffBreak => self.current_editor_mut().toggle_staff_break(),
            C::ToggleOpenRepeat => self.current_editor_mut().toggle_open_repeat(),
            C::RepeatClose => self.handle_repeat_close_action(),
            C::CreateAtr => self.open_atr_dialog(),
            C::RemoveAtr => {
                if let Err(msg) = self.current_editor_mut().remove_atr() {
                    self.dialog = ActiveDialog::Error(msg);
                }
            }
            C::TimeAtCursor => self.dialog = ActiveDialog::TimeAtCursor,
            C::TrackProperties => {
                let ti = self.current_editor().cursor.track_idx;
                self.open_track_properties(ti);
            }
            C::TrackEffects => self.open_track_effects(false),
            C::TrackEffect(focus) => self.open_track_effects_with_focus(false, focus),
            C::StrokeDown => self.current_editor_mut().toggle_track_stroke(true),
            C::StrokeUp => self.current_editor_mut().toggle_track_stroke(false),
            C::StringEffect(code) => self.current_editor_mut().toggle_string_effect(code),
            C::MutedString => {
                if self.current_editor_mut().enter_muted_or_stopped(MUTED_STRING) {
                    let doc = &self.tabs[self.active_tab];
                    self.midi.preview_space(
                        &doc.editor.song,
                        doc.editor.cursor.track_idx,
                        doc.editor.cursor.space_idx,
                        doc.editor.play_while_editing,
                        &self.options,
                    );
                }
            }
            C::StopString => {
                self.current_editor_mut().enter_muted_or_stopped(STOPPED_STRING);
            }
            C::AddTrack => self.open_add_track_dialog(),
            C::MoveTracks => self.dialog = ActiveDialog::MoveTracks,
            C::MergeTracks => self.open_merge_tracks_dialog(),
            C::Skills => {
                let has_sel = self.current_editor().selection.is_some();
                self.dialog = ActiveDialog::Skills(SkillsDialogState::open(has_sel));
            }
            C::RemoveUnusedBars => {
                let (bar_count, _) = self.current_editor().count_unused_bars_after_cursor();
                self.dialog = ActiveDialog::ConfirmRemoveUnusedBars { bar_count };
            }
            C::PlayAll => self.start_play(false),
            C::PlayTrack => self.start_play(true),
            C::Stop => self.stop_playback_now(true),
            C::ToggleMetronome => self.toggle_metronome(),
            C::ToggleRewindOnStop => {
                self.options.rewind_on_stop = !self.options.rewind_on_stop;
                self.options.save();
            }
            C::TogglePlayRepeats => {
                let ed = self.current_editor_mut();
                ed.ignore_repeats_on_playback = !ed.ignore_repeats_on_playback;
            }
            C::ZoomIn => self.step_zoom(1),
            C::ZoomOut => self.step_zoom(-1),
            C::ZoomReset => self.set_zoom_pct(100),
            C::ToggleToolbarLabels => {
                self.options.display_toolbar_labels = !self.options.display_toolbar_labels;
                self.options.save();
            }
            C::ToggleBeatLines => {
                // Saved with the theme, like the matching option in Settings.
                let name = self.options.active_theme_name.clone();
                if let Some(t) = self.options.themes.iter_mut().find(|t| t.name == name) {
                    t.show_subdivision_lines = !t.show_subdivision_lines;
                    let _ = crate::theme::AppOptions::save_theme_file(t);
                }
            }
            C::ToggleWindowMenus => {
                self.options.show_window_menus = !self.options.show_window_menus;
                self.options.save();
            }
            C::NextTab => {
                if self.tabs.len() > 1 {
                    self.active_tab = (self.active_tab + 1) % self.tabs.len();
                    self.ensure_active_tab_visible = true;
                }
            }
            C::PrevTab => {
                if self.tabs.len() > 1 {
                    self.active_tab = if self.active_tab == 0 {
                        self.tabs.len() - 1
                    } else {
                        self.active_tab - 1
                    };
                    self.ensure_active_tab_visible = true;
                }
            }
            C::KeyboardShortcuts => self.dialog = ActiveDialog::HelpShortcuts,
            C::UserGuide => open_user_guide(),
        }
    }
}

/// Opens the bundled HTML user guide in the default browser.
pub fn open_user_guide() {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Rabit.app/Contents/MacOS/rabit -> Rabit.app/Contents/Resources/
            candidates.push(dir.join("../Resources/USER_GUIDE.html"));
            candidates.push(dir.join("USER_GUIDE.html"));
            // Running from target/<profile>/ in the repo.
            candidates.push(dir.join("../../macos/USER_GUIDE.html"));
        }
    }
    candidates.push(std::path::PathBuf::from("macos/USER_GUIDE.html"));
    if let Some(path) = candidates.into_iter().find(|p| p.exists()) {
        let _ = std::process::Command::new("/usr/bin/open").arg(path).spawn();
    }
}

// ---------------------------------------------------------------------------
// Optional in-window menu strip (View ▸ Show Menus in Window)
// ---------------------------------------------------------------------------

pub const MENU_STRIP_H: f32 = 24.0;

/// Menu label with a fixed-width tick column, like a native NSMenu.
fn menu_label(text: &str, tick: Option<bool>) -> egui::WidgetText {
    use egui::text::{LayoutJob, TextFormat};
    use egui::{Color32, FontId};
    let Some(on) = tick else {
        return text.into();
    };
    let font = FontId::proportional(13.0);
    let mut job = LayoutJob::default();
    let tick_color = if on { Color32::PLACEHOLDER } else { Color32::TRANSPARENT };
    job.append("✓", 0.0, TextFormat::simple(font.clone(), tick_color));
    job.append(text, 7.0, TextFormat::simple(font, Color32::PLACEHOLDER));
    job.into()
}

fn has_checks(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| matches!(n, Node::Check(..)))
}

fn strip_nodes(
    ui: &mut egui::Ui,
    nodes: &[Node],
    st: &MenuState,
    recent: &[String],
    out: &mut Vec<MenuCmd>,
) {
    let ticks = has_checks(nodes);
    let tick = |on: bool| if ticks { Some(on) } else { None };
    for node in nodes {
        match node {
            Node::Item(cmd, text, sc) | Node::Check(cmd, text, sc) => {
                let on = matches!(node, Node::Check(..)) && st.checked(*cmd);
                let mut btn = egui::Button::new(menu_label(text, tick(on)));
                if let Some(sc) = sc {
                    btn = btn.shortcut_text(shortcut_glyphs(sc));
                }
                if ui.add_enabled(st.enabled(*cmd), btn).clicked() {
                    out.push(*cmd);
                    ui.close_menu();
                }
            }
            Node::Sep => {
                ui.separator();
            }
            Node::Sub(title, children) => {
                ui.menu_button(menu_label(title, tick(false)), |ui| {
                    ui.set_min_width(200.0);
                    strip_nodes(ui, children, st, recent, out);
                });
            }
            Node::Recent => {
                ui.menu_button(menu_label("Open Recent", tick(false)), |ui| {
                    ui.set_min_width(200.0);
                    if recent.is_empty() {
                        ui.add_enabled(false, egui::Button::new("No Recent Files"));
                    }
                    for (idx, path_str) in recent.iter().enumerate() {
                        let name = std::path::Path::new(path_str)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path_str.clone());
                        if ui.button(name).on_hover_text(path_str).clicked() {
                            out.push(MenuCmd::OpenRecent(idx));
                            ui.close_menu();
                        }
                    }
                    if !recent.is_empty() {
                        ui.separator();
                        if ui.button("Clear Menu").clicked() {
                            out.push(MenuCmd::ClearRecent);
                            ui.close_menu();
                        }
                    }
                });
            }
            // System item: lives in the native View menu only.
            Node::Fullscreen => {}
        }
    }
}

impl RabitApp {
    /// Draws File … Help as a strip under the title bar when the option is on.
    pub(super) fn render_window_menu_strip(
        &mut self,
        ctx: &egui::Context,
        bg: egui::Color32,
        hover: egui::Color32,
    ) {
        if !self.options.show_window_menus {
            return;
        }
        let st = self.menu_state();
        let recent = self.options.recent_files.clone();
        let mut clicked = Vec::new();
        egui::TopBottomPanel::top("rabit_menu_strip")
            .exact_height(MENU_STRIP_H)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(bg).inner_margin(egui::Margin::symmetric(8, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = egui::vec2(8.0, 2.0);
                    let v = ui.visuals_mut();
                    v.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    v.widgets.hovered.weak_bg_fill = hover;
                    v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                    v.widgets.open.weak_bg_fill = hover;
                    v.widgets.open.bg_stroke = egui::Stroke::NONE;
                    for top in app_menus() {
                        ui.menu_button(top.title, |ui| {
                            ui.set_min_width(230.0);
                            strip_nodes(ui, &top.nodes, &st, &recent, &mut clicked);
                        });
                    }
                });
            });
        for cmd in clicked {
            let dialog_open = !matches!(self.dialog, ActiveDialog::None);
            if dialog_open && !cmd.allowed_with_dialog() {
                continue;
            }
            self.run_menu_cmd(cmd, ctx);
        }
    }
}
