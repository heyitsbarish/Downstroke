#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
mod apple_synth;
mod delay;
mod editor;
mod ipc;
#[cfg(target_os = "macos")]
mod macos;
mod midi;
mod midi2tab;
mod model;
mod musicxml_export;
mod rbt_ext;
mod skills;
mod tbt;
mod theme;
mod ui;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

static SUPPRESS_PANIC_DIALOG: AtomicBool = AtomicBool::new(false);

pub mod embedded_songs {
    include!(concat!(env!("OUT_DIR"), "/embedded_tbts.rs"));
}

pub mod embedded_guide {
    include!(concat!(env!("OUT_DIR"), "/embedded_guide.rs"));
}

fn write_if_changed(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Ok(existing) = std::fs::read(path) {
        if existing == bytes {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

#[cfg(target_os = "windows")]
fn open_path_in_browser(path: &std::path::Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let ret = unsafe {
        ShellExecuteW(
            core::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            core::ptr::null(),
            core::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if ret > 32 {
        Ok(())
    } else {
        Err(format!("Failed to open user manual in browser (ShellExecuteW code {ret})."))
    }
}

#[cfg(target_os = "macos")]
fn open_path_in_browser(path: &std::path::Path) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open user manual in browser: {e}"))
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn open_path_in_browser(path: &std::path::Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open user manual in browser: {e}"))
}

pub fn open_user_guide() -> Result<PathBuf, String> {
    let html = embedded_guide::EMBEDDED_USER_GUIDE_HTML
        .ok_or_else(|| "The User Manual was not embedded in this build.".to_string())?;
    let base_dir = theme::AppOptions::app_data_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("rabit"));
    let html_path = base_dir.join("USER_GUIDE.html");
    write_if_changed(&html_path, html)
        .map_err(|e| format!("Failed to write user manual to {}: {e}", html_path.display()))?;
    for (rel, bytes) in embedded_guide::EMBEDDED_USER_GUIDE_ASSETS {
        let asset_path = base_dir.join(rel);
        let _ = write_if_changed(&asset_path, bytes);
    }
    open_path_in_browser(&html_path)?;
    Ok(html_path)
}

#[cfg(has_embedded_logo)]
pub const EMBEDDED_LOGO_PNG: Option<&[u8]> = Some(include_bytes!("../assets/logo.png"));
#[cfg(not(has_embedded_logo))]
pub const EMBEDDED_LOGO_PNG: Option<&[u8]> = None;

pub fn load_logo_rgba() -> Option<(Vec<u8>, u32, u32)> {
    if let Some(bytes) = EMBEDDED_LOGO_PNG {
        if let Ok(img) = image::load_from_memory(bytes) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return Some((rgba.into_raw(), w, h));
        }
    }

    let mut candidates = vec![PathBuf::from("assets/logo.png")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets").join("logo.png"));
            if let Some(up2) = dir.parent().and_then(|p| p.parent()) {
                candidates.push(up2.join("assets").join("logo.png"));
            }
        }
    }
    for p in candidates {
        if p.exists() {
            if let Ok(img) = image::open(&p) {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                return Some((rgba.into_raw(), w, h));
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn show_error_dialog(title: &str, message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    let title_wide: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
    let msg_wide: Vec<u16> = OsStr::new(message).encode_wide().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            msg_wide.as_ptr(),
            title_wide.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(target_os = "macos")]
fn show_error_dialog(title: &str, message: &str) {
    eprintln!("{title}: {message}");
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        "display alert \"{}\" message \"{}\" as critical buttons {{\"OK\"}} default button \"OK\"",
        esc(title),
        esc(message)
    );
    let _ = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .status();
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn show_error_dialog(title: &str, message: &str) {
    eprintln!("{title}: {message}");
}

fn write_error_log(message: &str) -> Option<PathBuf> {
    let path = std::env::temp_dir().join("downstroke-error.log");
    if std::fs::write(&path, message).is_ok() {
        Some(path)
    } else {
        None
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        if SUPPRESS_PANIC_DIALOG.load(Ordering::SeqCst) {
            return;
        }
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unexpected internal panic".to_string()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let mut full = format!(
            "Downstroke encountered an unexpected error:\n\n{payload}\n\nLocation: {location}"
        );
        if let Some(log_path) = write_error_log(&full) {
            full.push_str(&format!("\n\nDetails saved to:\n{}", log_path.display()));
        }
        show_error_dialog("Downstroke — Error", &full);
    }));
}

fn build_native_options(
    renderer: eframe::Renderer,
    icon: Option<Arc<egui::IconData>>,
) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("rabit")
        // eframe also copies this initial title onto the macOS app menu, so keep it plain there.
        .with_title(if cfg!(target_os = "macos") { "Downstroke" } else { "Untitled — Rabit" })
        .with_drag_and_drop(true)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([840.0, 520.0]);

    // macOS: keep the native window (traffic lights, resizing, full screen, snapping)
    // but extend content under a transparent title bar for a unified, Logic-style top.
    #[cfg(target_os = "macos")]
    {
        viewport = viewport
            .with_decorations(true)
            .with_fullsize_content_view(true)
            .with_title_shown(false)
            .with_titlebar_shown(false)
            .with_titlebar_buttons_shown(true);
    }
    #[cfg(not(target_os = "macos"))]
    {
        viewport = viewport.with_decorations(false);
    }

    if let Some(icon_data) = icon {
        viewport = viewport.with_icon(icon_data);
    }

    eframe::NativeOptions {
        renderer,
        viewport,
        ..Default::default()
    }
}

fn run_with_renderer(
    renderer: eframe::Renderer,
    icon: Option<Arc<egui::IconData>>,
    cli_paths: Vec<PathBuf>,
    ipc_slot: Arc<Mutex<Option<ipc::IpcPrimaryHandle>>>,
) -> Result<(), String> {
    let native_options = build_native_options(renderer, icon);
    let app_started = Arc::new(AtomicBool::new(false));
    let app_started_inner = Arc::clone(&app_started);

    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        eframe::run_native(
            "Downstroke",
            native_options,
            Box::new(move |cc| {
                app_started_inner.store(true, Ordering::SeqCst);
                SUPPRESS_PANIC_DIALOG.store(false, Ordering::SeqCst);
                let handle = ipc_slot.lock().ok().and_then(|mut g| g.take());
                if let Some(ref h) = handle {
                    h.set_egui_context(cc.egui_ctx.clone());
                }
                Ok(Box::new(ui::RabitApp::new(cc, cli_paths, handle)))
            }),
        )
    }));

    match attempt {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(err.to_string()),
        Err(panic_payload) => {
            let msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Renderer initialization panicked".to_string()
            };
            if app_started.load(Ordering::SeqCst) {
                Err(format!("Application panic: {msg}"))
            } else {
                Err(format!("Renderer panic: {msg}"))
            }
        }
    }
}

fn main() {
    install_panic_hook();

    let cli_paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();

    let ipc_handle = match ipc::startup_or_forward(&cli_paths) {
        ipc::InstanceStartup::ForwardedToExisting => return,
        ipc::InstanceStartup::Primary(handle) => handle,
    };

    // macOS: an empty icon keeps the bundle's light/dark icon instead of replacing it in the Dock.
    #[cfg(target_os = "macos")]
    let icon = Some(Arc::new(egui::IconData::default()));
    #[cfg(not(target_os = "macos"))]
    let icon = load_logo_rgba().map(|(rgba, width, height)| {
        Arc::new(egui::IconData {
            rgba,
            width,
            height,
        })
    });

    let ipc_slot = Arc::new(Mutex::new(Some(ipc_handle)));

    // Prefer native Metal via Wgpu on macOS (avoiding deprecated OpenGL translation);
    // elsewhere try OpenGL (Glow) first and fall back to Wgpu if initialization fails
    // (common on clean Windows installs with Microsoft Basic Display / OpenGL 1.1 drivers).
    let (primary_renderer, primary_name, fallback_renderer, fallback_name) =
        if cfg!(target_os = "macos") {
            (
                eframe::Renderer::Wgpu,
                "WGPU (Metal)",
                eframe::Renderer::Glow,
                "OpenGL (Glow)",
            )
        } else {
            (
                eframe::Renderer::Glow,
                "OpenGL (Glow)",
                eframe::Renderer::Wgpu,
                "WGPU",
            )
        };

    SUPPRESS_PANIC_DIALOG.store(true, Ordering::SeqCst);
    let primary_res = run_with_renderer(
        primary_renderer,
        icon.clone(),
        cli_paths.clone(),
        Arc::clone(&ipc_slot),
    );
    SUPPRESS_PANIC_DIALOG.store(false, Ordering::SeqCst);

    let primary_err = match primary_res {
        Ok(()) => return,
        Err(err) => err,
    };

    let can_retry_fallback = ipc_slot.lock().map(|g| g.is_some()).unwrap_or(false);
    if !can_retry_fallback {
        let mut msg = format!("Downstroke failed after startup:\n\n{primary_err}");
        if let Some(log_path) = write_error_log(&msg) {
            msg.push_str(&format!("\n\nDetails saved to:\n{}", log_path.display()));
        }
        show_error_dialog("Downstroke — Error", &msg);
        std::process::exit(1);
    }

    if let Err(fallback_err) = run_with_renderer(
        fallback_renderer,
        icon,
        cli_paths,
        ipc_slot,
    ) {
        let mut msg = format!(
            "Downstroke could not initialize graphics rendering.\n\n\
             {primary_name} error:\n{primary_err}\n\n\
             {fallback_name} fallback error:\n{fallback_err}\n\n\
             Make sure graphics drivers are installed (Vulkan / Metal / DirectX 12)."
        );
        if let Some(log_path) = write_error_log(&msg) {
            msg.push_str(&format!("\n\nDetails saved to:\n{}", log_path.display()));
        }
        show_error_dialog("Downstroke — Startup Error", &msg);
        std::process::exit(1);
    }
}
