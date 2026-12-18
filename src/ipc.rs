use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};

pub struct IpcPrimaryHandle {
    pub rx: mpsc::Receiver<IpcCommand>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    #[cfg(target_os = "windows")]
    _mutex_handle: isize,
    #[cfg(target_os = "macos")]
    tx: mpsc::Sender<IpcCommand>,
}

impl IpcPrimaryHandle {
    pub fn set_egui_context(&self, ctx: egui::Context) {
        if let Ok(mut guard) = self.ctx_slot.lock() {
            *guard = Some(ctx);
        }
        // AppKit installs its own default Apple Event handlers while finishing launch;
        // re-register ours now that the app is running so later Finder opens reach us.
        #[cfg(target_os = "macos")]
        crate::macos::install_open_documents_handler(self.tx.clone(), Arc::clone(&self.ctx_slot));
    }
}

#[cfg(target_os = "windows")]
impl Drop for IpcPrimaryHandle {
    fn drop(&mut self) {
        if self._mutex_handle != 0 {
            #[link(name = "kernel32")]
            extern "system" {
                fn CloseHandle(h_object: isize) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self._mutex_handle);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct IpcCommand {
    pub focus: bool,
    pub paths: Vec<PathBuf>,
}

pub enum InstanceStartup {
    Primary(IpcPrimaryHandle),
    ForwardedToExisting,
}

pub fn startup_or_forward(cli_paths: &[PathBuf]) -> InstanceStartup {
    #[cfg(target_os = "windows")]
    {
        windows_impl::startup_or_forward(cli_paths)
    }
    #[cfg(target_os = "macos")]
    {
        // LaunchServices keeps one instance per app bundle and delivers documents as
        // Apple Events, so there is nothing to forward. Register the handler before the
        // event loop starts so a document that launched the app is not missed.
        let _ = cli_paths;
        let (tx, rx) = mpsc::channel();
        let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        crate::macos::install_open_documents_handler(tx.clone(), Arc::clone(&ctx_slot));
        InstanceStartup::Primary(IpcPrimaryHandle { rx, ctx_slot, tx })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = cli_paths;
        let (_tx, rx) = mpsc::channel();
        InstanceStartup::Primary(IpcPrimaryHandle {
            rx,
            ctx_slot: Arc::new(Mutex::new(None)),
        })
    }
}

pub fn bring_app_to_foreground(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    #[cfg(target_os = "windows")]
    {
        windows_impl::raise_native_window();
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::{IpcCommand, IpcPrimaryHandle, InstanceStartup};
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    const PIPE_PATH_STR: &str = r"\\.\pipe\rabit-ipc";
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const INVALID_HANDLE_VALUE: isize = -1;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const SW_RESTORE: i32 = 9;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(lp_mutex_attributes: *const u8, b_initial_owner: i32, lp_name: *const u16) -> isize;
        fn GetLastError() -> u32;
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const u8,
        ) -> isize;
        fn ConnectNamedPipe(h_named_pipe: isize, lp_overlapped: *mut u8) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: isize) -> i32;
        fn ReadFile(
            h_file: isize,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut u8,
        ) -> i32;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        fn EnumWindows(lp_enum_func: extern "system" fn(isize, isize) -> i32, l_param: isize) -> i32;
        fn GetWindowThreadProcessId(h_wnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn IsWindowVisible(h_wnd: isize) -> i32;
        fn IsIconic(h_wnd: isize) -> i32;
        fn ShowWindow(h_wnd: isize, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(h_wnd: isize) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    pub fn startup_or_forward(cli_paths: &[PathBuf]) -> InstanceStartup {
        let mutex_name = to_wide("Local\\RabitSingleInstanceMutex");
        let mut handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
        let already = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };

        if handle != 0 && already {
            unsafe {
                let _ = CloseHandle(handle);
            }
            handle = 0;
            if send_to_existing(cli_paths) {
                return InstanceStartup::ForwardedToExisting;
            }
            // If forwarding failed (e.g. stale startup race), continue gracefully
        }

        let (tx, rx) = mpsc::channel();
        let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        let ctx_bg = Arc::clone(&ctx_slot);

        thread::spawn(move || {
            run_pipe_server(tx, ctx_bg);
        });

        InstanceStartup::Primary(IpcPrimaryHandle {
            rx,
            ctx_slot,
            _mutex_handle: handle,
        })
    }

    fn send_to_existing(cli_paths: &[PathBuf]) -> bool {
        let mut payload = String::from("FOCUS\n");
        for p in cli_paths {
            let abs = std::fs::canonicalize(p).unwrap_or_else(|_| {
                if p.is_absolute() {
                    p.clone()
                } else if let Ok(cwd) = std::env::current_dir() {
                    cwd.join(p)
                } else {
                    p.clone()
                }
            });
            let s = abs.to_string_lossy();
            let clean = s.strip_prefix(r"\\?\").unwrap_or(&s);
            payload.push_str(clean);
            payload.push('\n');
        }

        let pipe_w = to_wide(PIPE_PATH_STR);
        for attempt in 0..8 {
            match OpenOptions::new().write(true).open(PIPE_PATH_STR) {
                Ok(mut f) => {
                    unsafe {
                        // Allow the running instance to take foreground focus
                        let _ = AllowSetForegroundWindow(u32::MAX);
                    }
                    if f.write_all(payload.as_bytes()).is_ok() {
                        let _ = f.flush();
                        return true;
                    }
                }
                Err(_) => {
                    if attempt < 7 {
                        unsafe {
                            let _ = WaitNamedPipeW(pipe_w.as_ptr(), 120);
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        }
        false
    }

    fn run_pipe_server(tx: mpsc::Sender<IpcCommand>, ctx_slot: Arc<Mutex<Option<egui::Context>>>) {
        const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
        const MAX_IPC_BYTES: usize = 1024 * 1024;
        let pipe_w = to_wide(PIPE_PATH_STR);
        loop {
            let h_pipe = unsafe {
                CreateNamedPipeW(
                    pipe_w.as_ptr(),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    16,
                    0,
                    8192,
                    0,
                    std::ptr::null(),
                )
            };
            if h_pipe == INVALID_HANDLE_VALUE || h_pipe == 0 {
                thread::sleep(Duration::from_millis(250));
                continue;
            }

            let connected = unsafe {
                let ok = ConnectNamedPipe(h_pipe, std::ptr::null_mut());
                ok != 0 || GetLastError() == ERROR_PIPE_CONNECTED
            };

            if connected {
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let mut bytes_read: u32 = 0;
                    let ok = unsafe {
                        ReadFile(
                            h_pipe,
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                            &mut bytes_read,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || bytes_read == 0 {
                        break;
                    }
                    let remaining = MAX_IPC_BYTES.saturating_sub(raw.len());
                    if remaining == 0 {
                        break;
                    }
                    let take = (bytes_read as usize).min(remaining);
                    raw.extend_from_slice(&buf[..take]);
                }

                let text = String::from_utf8_lossy(&raw);
                let mut focus = false;
                let mut paths = Vec::new();
                for line in text.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if trimmed == "FOCUS" {
                        focus = true;
                    } else {
                        paths.push(PathBuf::from(trimmed));
                    }
                }

                if focus || !paths.is_empty() {
                    let _ = tx.send(IpcCommand { focus, paths });
                    if let Ok(guard) = ctx_slot.lock() {
                        if let Some(ctx) = guard.as_ref() {
                            ctx.request_repaint();
                        }
                    }
                }

                unsafe {
                    let _ = DisconnectNamedPipe(h_pipe);
                }
            }

            unsafe {
                let _ = CloseHandle(h_pipe);
            }
        }
    }

    pub fn raise_native_window() {
        extern "system" fn enum_proc(hwnd: isize, target_pid: isize) -> i32 {
            let mut pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == target_pid as u32 && IsWindowVisible(hwnd) != 0 {
                    if IsIconic(hwnd) != 0 {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                    return 0;
                }
            }
            1
        }
        unsafe {
            let pid = GetCurrentProcessId();
            let _ = EnumWindows(enum_proc, pid as isize);
        }
    }
}

pub fn read_clipboard_text_os() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        windows_clip::read_text()
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos::read_clipboard_text()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows_clip {
    const CF_UNICODETEXT: u32 = 13;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(h_wnd_new_owner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> isize;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(h_mem: isize) -> *const u16;
        fn GlobalUnlock(h_mem: isize) -> i32;
    }

    pub fn read_text() -> Option<String> {
        unsafe {
            if OpenClipboard(0) == 0 {
                return None;
            }
            let h_data = GetClipboardData(CF_UNICODETEXT);
            let mut result = None;
            if h_data != 0 {
                let ptr = GlobalLock(h_data);
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 4096 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    result = Some(String::from_utf16_lossy(slice));
                    let _ = GlobalUnlock(h_data);
                }
            }
            let _ = CloseClipboard();
            result
        }
    }
}
