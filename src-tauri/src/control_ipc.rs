//! Single-instance local Named Pipe IPC (`\\.\pipe\LumenHID.Control`) and CLI deep-link routing
//! for external desktop hosts (such as NodeLane Island `devices-lumenhid` plugin).
//!
//! Protocol: newline-delimited UTF-8 JSON requests & responses over a local-only named pipe.
//! Supported commands:
//! - `{"cmd":"open_device","deviceId":"...","category":"mouse|keyboard|headset"}`
//! - `{"cmd":"show_main"}`
//! - `{"cmd":"refresh"}`
//! - `{"cmd":"get_devices"}`

use crate::taskbar_hub;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

pub const CONTROL_PIPE_NAME: &str = r"\\.\pipe\LumenHID.Control";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaunchOptions {
    pub minimized: bool,
    pub open_device_id: Option<String>,
    pub open_category: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingNavigate {
    #[serde(rename = "deviceId")]
    pub device_id: String,
    pub category: String,
}

#[derive(Debug, Deserialize)]
struct ControlRequest {
    cmd: String,
    #[serde(rename = "deviceId", default)]
    device_id: Option<String>,
    #[serde(default)]
    category: Option<String>,
}

#[derive(Debug, Serialize)]
struct ControlResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    devices: Option<serde_json::Value>,
}

static PENDING_NAV: OnceLock<Mutex<Option<PendingNavigate>>> = OnceLock::new();
static CACHED_PROFILE_DEVICES: OnceLock<Mutex<Option<serde_json::Value>>> = OnceLock::new();
static SERVER_STOP: AtomicBool = AtomicBool::new(false);

fn pending_nav_lock() -> &'static Mutex<Option<PendingNavigate>> {
    PENDING_NAV.get_or_init(|| Mutex::new(None))
}

fn cached_devices_lock() -> &'static Mutex<Option<serde_json::Value>> {
    CACHED_PROFILE_DEVICES.get_or_init(|| Mutex::new(None))
}

pub fn parse_args<I, S>(args: I) -> LaunchOptions
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = LaunchOptions::default();
    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref().trim();
        match arg {
            "--minimized" => opts.minimized = true,
            "--open-device" => {
                if let Some(val) = iter.next() {
                    let s = val.as_ref().trim();
                    if !s.is_empty() {
                        opts.open_device_id = Some(s.to_string());
                    }
                }
            }
            "--category" => {
                if let Some(val) = iter.next() {
                    let s = val.as_ref().trim();
                    if !s.is_empty() {
                        opts.open_category = Some(normalize_category(s).to_string());
                    }
                }
            }
            _ => {
                if let Some(val) = arg.strip_prefix("--open-device=") {
                    let s = val.trim();
                    if !s.is_empty() {
                        opts.open_device_id = Some(s.to_string());
                    }
                } else if let Some(val) = arg.strip_prefix("--category=") {
                    let s = val.trim();
                    if !s.is_empty() {
                        opts.open_category = Some(normalize_category(s).to_string());
                    }
                }
            }
        }
    }
    opts
}

pub fn normalize_category(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "keyboard" | "kbd" => "keyboard",
        "headset" | "audio" | "headphones" | "earphone" => "headset",
        _ => "mouse",
    }
}

pub fn set_pending_navigate(device_id: String, category: String) {
    if let Ok(mut guard) = pending_nav_lock().lock() {
        *guard = Some(PendingNavigate {
            device_id,
            category: normalize_category(&category).to_string(),
        });
    }
}

pub fn take_pending_navigate() -> Option<PendingNavigate> {
    pending_nav_lock().lock().ok().and_then(|mut g| g.take())
}

pub fn update_cached_devices_json(devices_json: serde_json::Value) {
    if let Ok(mut guard) = cached_devices_lock().lock() {
        *guard = Some(devices_json);
    }
}

fn read_devices_for_ipc() -> serde_json::Value {
    if let Ok(guard) = cached_devices_lock().lock() {
        if let Some(val) = guard.as_ref() {
            return val.clone();
        }
    }
    // Fallback to portable profile.json when memory cache isn't warmed yet
    if let Ok(dir) = crate::portable_data_dir() {
        let path = dir.join("profile.json");
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(devs) = parsed.get("devices") {
                    return devs.clone();
                }
            }
        }
    }
    serde_json::Value::Array(Vec::new())
}

fn dispatch_request(app: &AppHandle, raw_line: &str) -> ControlResponse {
    let req: ControlRequest = match serde_json::from_str(raw_line.trim()) {
        Ok(r) => r,
        Err(e) => {
            return ControlResponse {
                ok: false,
                message: Some(format!("invalid request: {e}")),
                devices: None,
            }
        }
    };

    match req.cmd.as_str() {
        "ping" => ControlResponse {
            ok: true,
            message: Some("pong".to_string()),
            devices: None,
        },
        "open_device" => {
            let dev_id = req.device_id.unwrap_or_default();
            let category = normalize_category(req.category.as_deref().unwrap_or("mouse"));
            let _ = taskbar_hub::open_device_from_hub(app, &dev_id, category);
            ControlResponse {
                ok: true,
                message: Some(format!("opened {dev_id} ({category})")),
                devices: None,
            }
        }
        "show_main" => {
            let res = taskbar_hub::show_main_window(app);
            ControlResponse {
                ok: res.is_ok(),
                message: res.err().or_else(|| Some("shown".to_string())),
                devices: None,
            }
        }
        "refresh" => {
            for label in ["main", taskbar_hub::HUB_WINDOW_LABEL] {
                if let Some(win) = app.get_webview_window(label) {
                    let _ = win.eval("window.dispatchEvent(new CustomEvent('lumen-hub-refresh'));");
                }
            }
            let devs = read_devices_for_ipc();
            ControlResponse {
                ok: true,
                message: Some("refresh_triggered".to_string()),
                devices: Some(devs),
            }
        }
        "get_devices" => ControlResponse {
            ok: true,
            message: None,
            devices: Some(read_devices_for_ipc()),
        },
        other => ControlResponse {
            ok: false,
            message: Some(format!("unknown cmd: {other}")),
            devices: None,
        },
    }
}

#[cfg(windows)]
mod win_pipe {
    use super::{dispatch_request, ControlResponse, CONTROL_PIPE_NAME, SERVER_STOP};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Duration;
    use tauri::AppHandle;

    const INVALID_HANDLE_VALUE: isize = -1;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_PIPE_BUSY: u32 = 231;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const core::ffi::c_void,
        ) -> isize;
        fn ConnectNamedPipe(h_named_pipe: isize, lp_overlapped: *mut core::ffi::c_void) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: isize) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const core::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn ReadFile(
            h_file: isize,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn WriteFile(
            h_file: isize,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn FlushFileBuffers(h_file: isize) -> i32;
        fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }

    const ASFW_ANY: u32 = 0xFFFF_FFFF;

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    /// Tries to forward a JSON command to an already-running LumenHID instance.
    /// Returns `true` if an active instance accepted the command.
    pub fn send_to_existing(payload_json: &str) -> bool {
        // Grant the already-running instance permission to bring its window to the foreground.
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        let pipe_name = to_wide(CONTROL_PIPE_NAME);
        for _ in 0..3 {
            let handle = unsafe {
                CreateFileW(
                    pipe_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                let mut line = payload_json.trim_end().to_string();
                line.push('\n');
                let mut written: u32 = 0;
                let ok_write = unsafe {
                    WriteFile(
                        handle,
                        line.as_ptr(),
                        line.len() as u32,
                        &mut written,
                        ptr::null_mut(),
                    )
                };
                if ok_write != 0 {
                    unsafe {
                        let _ = FlushFileBuffers(handle);
                        let mut ack = [0u8; 256];
                        let mut read: u32 = 0;
                        let _ = ReadFile(
                            handle,
                            ack.as_mut_ptr(),
                            ack.len() as u32,
                            &mut read,
                            ptr::null_mut(),
                        );
                    }
                }
                    unsafe {
                        let _ = CloseHandle(handle as *mut core::ffi::c_void);
                    }
                return ok_write != 0;
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                unsafe {
                    let _ = WaitNamedPipeW(pipe_name.as_ptr(), 300);
                }
                thread::sleep(Duration::from_millis(40));
            } else {
                return false;
            }
        }
        false
    }

    pub fn spawn_server(app: AppHandle) {
        SERVER_STOP.store(false, Ordering::Release);
        let pipe_name = to_wide(CONTROL_PIPE_NAME);
        let create_instance = move || unsafe {
            CreateNamedPipeW(
                pipe_name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE
                    | PIPE_READMODE_BYTE
                    | PIPE_WAIT
                    | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                8192,
                0,
                ptr::null(),
            )
        };
        let _ = thread::Builder::new()
            .name("lumen-control-ipc".to_string())
            .spawn(move || {
                let mut current = create_instance();
                while !SERVER_STOP.load(Ordering::Acquire) {
                    if current == INVALID_HANDLE_VALUE {
                        thread::sleep(Duration::from_millis(250));
                        current = create_instance();
                        continue;
                    }
                    let handle = current;
                    let connected = unsafe { ConnectNamedPipe(handle, ptr::null_mut()) != 0 }
                        || unsafe { GetLastError() == ERROR_PIPE_CONNECTED };
                    // Immediately prepare the next listening instance so consecutive clients
                    // never hit ERROR_FILE_NOT_FOUND between Disconnect and CreateNamedPipeW.
                    current = if SERVER_STOP.load(Ordering::Acquire) {
                        INVALID_HANDLE_VALUE
                    } else {
                        create_instance()
                    };
                    if !connected || SERVER_STOP.load(Ordering::Acquire) {
                        unsafe {
                            let _ = CloseHandle(handle as *mut core::ffi::c_void);
                        }
                        continue;
                    }

                    // Handle client request with capped buffer (up to 8 KiB per line)
                    let mut buf = Vec::with_capacity(1024);
                    let mut chunk = [0u8; 512];
                    loop {
                        let mut read: u32 = 0;
                        let ok = unsafe {
                            ReadFile(
                                handle,
                                chunk.as_mut_ptr(),
                                chunk.len() as u32,
                                &mut read,
                                ptr::null_mut(),
                            )
                        };
                        if ok == 0 || read == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..read as usize]);
                        if buf.contains(&b'\n') || buf.len() >= 8192 {
                            break;
                        }
                    }

                    let resp = if let Ok(raw) = std::str::from_utf8(&buf) {
                        if raw.trim().is_empty() {
                            ControlResponse {
                                ok: false,
                                message: Some("empty".to_string()),
                                devices: None,
                            }
                        } else {
                            dispatch_request(&app, raw)
                        }
                    } else {
                        ControlResponse {
                            ok: false,
                            message: Some("invalid utf8".to_string()),
                            devices: None,
                        }
                    };

                    if let Ok(mut out) = serde_json::to_string(&resp) {
                        out.push('\n');
                        let mut written: u32 = 0;
                        unsafe {
                            let _ = WriteFile(
                                handle,
                                out.as_ptr(),
                                out.len() as u32,
                                &mut written,
                                ptr::null_mut(),
                            );
                            let _ = FlushFileBuffers(handle);
                        }
                    }

                    unsafe {
                        let _ = DisconnectNamedPipe(handle);
                        let _ = CloseHandle(handle as *mut core::ffi::c_void);
                    }
                }
                if current != INVALID_HANDLE_VALUE {
                    unsafe {
                        let _ = CloseHandle(current as *mut core::ffi::c_void);
                    }
                }
            });
    }

    pub fn stop_server() {
        SERVER_STOP.store(true, Ordering::Release);
        // Wake blocking ConnectNamedPipe cleanly
        let _ = send_to_existing(r#"{"cmd":"ping"}"#);
    }
}

#[cfg(not(windows))]
mod win_pipe {
    use tauri::AppHandle;
    pub fn send_to_existing(_payload_json: &str) -> bool {
        false
    }
    pub fn spawn_server(_app: AppHandle) {}
    pub fn stop_server() {}
}

/// Called early in `main()` before launching WebView2.
/// Returns `true` if another running instance handled the launch request and this process should exit.
pub fn forward_if_already_running(opts: &LaunchOptions) -> bool {
    let payload = if let Some(dev_id) = opts.open_device_id.as_deref() {
        let category = normalize_category(opts.open_category.as_deref().unwrap_or("mouse"));
        serde_json::json!({
            "cmd": "open_device",
            "deviceId": dev_id,
            "category": category,
        })
        .to_string()
    } else if opts.minimized {
        // Already running in background: don't disturb the user or spawn a duplicate
        serde_json::json!({ "cmd": "get_devices" }).to_string()
    } else {
        serde_json::json!({ "cmd": "show_main" }).to_string()
    };
    win_pipe::send_to_existing(&payload)
}

pub fn start_server(app: AppHandle) {
    win_pipe::spawn_server(app);
}

pub fn stop_server() {
    win_pipe::stop_server();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_device_and_minimized_flags() {
        let opts = parse_args([
            "--minimized",
            "--open-device",
            "hw-0x1D57-0xFA65-inphic-in10-kp-8k",
            "--category",
            "MOUSE",
        ]);
        assert!(opts.minimized);
        assert_eq!(
            opts.open_device_id.as_deref(),
            Some("hw-0x1D57-0xFA65-inphic-in10-kp-8k")
        );
        assert_eq!(opts.open_category.as_deref(), Some("mouse"));

        let eq = parse_args(["--open-device=abc", "--category=audio"]);
        assert_eq!(eq.open_device_id.as_deref(), Some("abc"));
        assert_eq!(eq.open_category.as_deref(), Some("headset"));
    }

    #[test]
    fn normalizes_category_aliases() {
        assert_eq!(normalize_category("keyboard"), "keyboard");
        assert_eq!(normalize_category("kbd"), "keyboard");
        assert_eq!(normalize_category("audio"), "headset");
        assert_eq!(normalize_category("headphones"), "headset");
        assert_eq!(normalize_category("mouse"), "mouse");
        assert_eq!(normalize_category("unknown"), "mouse");
    }
}
