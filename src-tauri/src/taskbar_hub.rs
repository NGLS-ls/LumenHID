use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const HUB_WINDOW_LABEL: &str = "battery-hub";
pub const COLLAPSED_WIDTH_LOGICAL: u32 = 108;
pub const COLLAPSED_HEIGHT_LOGICAL: u32 = 36;
pub const EXPANDED_WIDTH_LOGICAL: u32 = 332;
pub const DEFAULT_EXPANDED_HEIGHT_LOGICAL: u32 = 400;

static HUB_EXPANDED: AtomicBool = AtomicBool::new(false);
static ALLOW_EXIT: AtomicBool = AtomicBool::new(false);
static HUB_KEEP_ALIVE_SPAWNED: AtomicBool = AtomicBool::new(false);
static LAST_EXPAND_TOGGLE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TaskbarHubSettings {
    pub enabled: bool,
    pub strategy: String,
    pub refresh_interval_secs: u64,
    pub keep_running_on_close: bool,
    pub auto_start: bool,
    pub offset_right_px: i32,
    pub theme: String,
}

impl Default for TaskbarHubSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            strategy: "lowest".to_string(),
            refresh_interval_secs: 30,
            keep_running_on_close: true,
            auto_start: false,
            offset_right_px: 220,
            theme: "auto".to_string(),
        }
    }
}

impl TaskbarHubSettings {
    pub fn sanitized(mut self) -> Self {
        self.strategy = match self.strategy.trim() {
            "carousel" => "carousel".to_string(),
            _ => "lowest".to_string(),
        };
        self.refresh_interval_secs = match self.refresh_interval_secs {
            15 | 30 | 60 => self.refresh_interval_secs,
            v if v <= 20 => 15,
            v if v <= 45 => 30,
            _ => 60,
        };
        self.offset_right_px = self.offset_right_px.clamp(40, 900);
        self.theme = match self.theme.trim() {
            "light" => "light".to_string(),
            "dark" => "dark".to_string(),
            _ => "auto".to_string(),
        };
        self
    }
}

pub fn load_settings(data_dir: &Path) -> TaskbarHubSettings {
    let path = data_dir.join("hub_settings.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return TaskbarHubSettings::default();
    };
    serde_json::from_str::<TaskbarHubSettings>(&raw)
        .map(|s| s.sanitized())
        .unwrap_or_default()
}

pub fn save_settings(
    data_dir: &Path,
    settings: TaskbarHubSettings,
) -> Result<TaskbarHubSettings, String> {
    let clean = settings.sanitized();
    fs::create_dir_all(data_dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = data_dir.join("hub_settings.json");
    let content =
        serde_json::to_string_pretty(&clean).map_err(|e| format!("序列化 Hub 配置失败: {e}"))?;
    fs::write(&path, content).map_err(|e| format!("写入 hub_settings.json 失败: {e}"))?;
    Ok(clean)
}

pub fn is_hub_expanded() -> bool {
    HUB_EXPANDED.load(Ordering::Acquire)
}

pub fn mark_allow_exit() {
    ALLOW_EXIT.store(true, Ordering::Release);
}

pub fn should_hide_main_on_close(data_dir: &Path) -> bool {
    if ALLOW_EXIT.load(Ordering::Acquire) {
        return false;
    }
    let settings = load_settings(data_dir);
    settings.enabled && settings.keep_running_on_close
}

/// Computes the exact physical `(x, y, width, height)` for the battery-hub window.
/// Both collapsed and expanded states share the exact same `(anchor_right, anchor_bottom)`
/// so the capsule stays pixel-stationary while the frosted popover expands upward above it.
pub fn compute_hub_rect(
    taskbar: WinRect,
    screen_w: i32,
    screen_h: i32,
    scale: f64,
    offset_right_logical: i32,
    expanded: bool,
    expanded_height_logical: u32,
) -> (i32, i32, u32, u32) {
    let scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let offset_right_logical = offset_right_logical.clamp(40, 900);
    let collapsed_w = ((COLLAPSED_WIDTH_LOGICAL as f64) * scale).round() as i32;
    let collapsed_h = ((COLLAPSED_HEIGHT_LOGICAL as f64) * scale).round() as i32;
    let taskbar_h = (taskbar.bottom - taskbar.top).max(collapsed_h);

    let anchor_right = (taskbar.right - ((offset_right_logical as f64) * scale).round() as i32)
        .clamp(collapsed_w.min(screen_w.max(collapsed_w)), screen_w.max(collapsed_w));
    let anchor_bottom =
        (taskbar.top + ((taskbar_h + collapsed_h) / 2)).clamp(collapsed_h, screen_h.max(collapsed_h));

    let (target_w, target_h) = if expanded {
        let exp_h = expanded_height_logical.clamp(240, 520);
        (
            ((EXPANDED_WIDTH_LOGICAL as f64) * scale).round() as i32,
            ((exp_h as f64) * scale).round() as i32,
        )
    } else {
        (collapsed_w, collapsed_h)
    };

    let w_clamped = target_w.max(1).min(screen_w.max(target_w));
    let h_clamped = target_h.max(1).min(screen_h.max(target_h));

    let x = (anchor_right - w_clamped).clamp(0, (screen_w - w_clamped).max(0));
    let y = (anchor_bottom - h_clamped).clamp(0, (screen_h - h_clamped).max(0));

    (x, y, w_clamped as u32, h_clamped as u32)
}

#[cfg(windows)]
mod win_api {
    use super::WinRect;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const HWND_TOPMOST: isize = -1;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[repr(C)]
    struct NativeRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut NativeRect) -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn query_screen_and_taskbar(scale: f64) -> (i32, i32, WinRect) {
        let scale = if scale.is_finite() && scale > 0.25 {
            scale
        } else {
            1.0
        };
        unsafe {
            let screen_w = GetSystemMetrics(SM_CXSCREEN).max(800);
            let screen_h = GetSystemMetrics(SM_CYSCREEN).max(600);
            let class_w = to_wide("Shell_TrayWnd");
            let hwnd = FindWindowW(class_w.as_ptr(), std::ptr::null());
            let mut rc = NativeRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if hwnd != 0 && GetWindowRect(hwnd, &mut rc) != 0 {
                let h = rc.bottom - rc.top;
                let w = rc.right - rc.left;
                // Ensure Shell_TrayWnd appears to be a valid bottom horizontal taskbar strip
                if w >= 200 && h >= 20 && rc.bottom > rc.top && rc.bottom <= screen_h + 16 {
                    return (
                        screen_w,
                        screen_h,
                        WinRect {
                            left: rc.left,
                            top: rc.top,
                            right: rc.right,
                            bottom: rc.bottom,
                        },
                    );
                }
            }

            let fallback_h = (48.0 * scale).round() as i32;
            (
                screen_w,
                screen_h,
                WinRect {
                    left: 0,
                    top: (screen_h - fallback_h).max(0),
                    right: screen_w,
                    bottom: screen_h,
                },
            )
        }
    }

    pub fn promote_topmost_no_activate(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn sync_autostart_registry(enabled: bool) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exe_str = exe.to_string_lossy();
        // Never pollute HKCU Run with a transient Cargo target/debug dev binary
        if exe_str.to_ascii_lowercase().contains("\\target\\debug\\") {
            return;
        }

        let key = r"HKCU\Software\Microsoft\CurrentVersion\Run";
        if enabled {
            let cmd_val = format!("\"{exe_str}\" --minimized");
            let _ = Command::new("reg")
                .args(["add", key, "/v", "LumenHID", "/t", "REG_SZ", "/d", &cmd_val, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        } else {
            let _ = Command::new("reg")
                .args(["delete", key, "/v", "LumenHID", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
}

#[cfg(not(windows))]
mod win_api {
    use super::WinRect;

    pub fn query_screen_and_taskbar(scale: f64) -> (i32, i32, WinRect) {
        let h = (48.0 * scale.max(1.0)).round() as i32;
        (
            1920,
            1080,
            WinRect {
                left: 0,
                top: 1080 - h,
                right: 1920,
                bottom: 1080,
            },
        )
    }

    pub fn promote_topmost_no_activate(_hwnd: isize) {}

    pub fn sync_autostart_registry(_enabled: bool) {}
}

pub fn sync_autostart(enabled: bool) {
    win_api::sync_autostart_registry(enabled);
}

fn promote_window_topmost(win: &WebviewWindow) {
    let _ = win.set_always_on_top(true);
    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        win_api::promote_topmost_no_activate(hwnd.0 as isize);
    }
}

fn apply_hub_geometry(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &TaskbarHubSettings,
    expanded: bool,
    expanded_height_logical: Option<u32>,
) {
    let scale = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.scale_factor())
        .or_else(|| win.scale_factor().ok())
        .unwrap_or(1.0);
    let (screen_w, screen_h, taskbar) = win_api::query_screen_and_taskbar(scale);
    let exp_h = expanded_height_logical.unwrap_or(DEFAULT_EXPANDED_HEIGHT_LOGICAL);
    let (x, y, w, h) = compute_hub_rect(
        taskbar,
        screen_w,
        screen_h,
        scale,
        settings.offset_right_px,
        expanded,
        exp_h,
    );

    let _ = win.set_size(PhysicalSize::new(w, h));
    let _ = win.set_position(PhysicalPosition::new(x, y));
    promote_window_topmost(win);
}

fn dispatch_hub_expanded_state(app: &tauri::AppHandle, expanded: bool) {
    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        let js = format!(
            "window.dispatchEvent(new CustomEvent('lumen-hub-state', {{ detail: {{ expanded: {expanded} }} }}));"
        );
        let _ = win.eval(&js);
    }
}

pub fn broadcast_settings(app: &tauri::AppHandle, settings: &TaskbarHubSettings) {
    let Ok(json) = serde_json::to_string(settings) else {
        return;
    };
    let js = format!("window.dispatchEvent(new CustomEvent('lumen-hub-settings', {{ detail: {json} }}));");
    for label in ["main", HUB_WINDOW_LABEL] {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.eval(&js);
        }
    }
}

fn ensure_topmost_keep_alive_loop(app: &tauri::AppHandle) {
    if HUB_KEEP_ALIVE_SPAWNED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let handle = app.clone();
    std::thread::Builder::new()
        .name("lumen-hub-topmost".to_string())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if ALLOW_EXIT.load(Ordering::Acquire) {
                break;
            }
            if let Some(win) = handle.get_webview_window(HUB_WINDOW_LABEL) {
                if !is_hub_expanded() {
                    promote_window_topmost(&win);
                }
            }
        })
        .ok();
}

pub fn ensure_hub_window(
    app: &tauri::AppHandle,
    settings: &TaskbarHubSettings,
) -> Result<(), String> {
    ensure_topmost_keep_alive_loop(app);

    if let Some(existing) = app.get_webview_window(HUB_WINDOW_LABEL) {
        apply_hub_geometry(app, &existing, settings, is_hub_expanded(), None);
        let _ = existing.show();
        promote_window_topmost(&existing);
        return Ok(());
    }

    HUB_EXPANDED.store(false, Ordering::Release);

    let win = WebviewWindowBuilder::new(
        app,
        HUB_WINDOW_LABEL,
        WebviewUrl::App("index.html?view=battery-hub".into()),
    )
    .title("LumenHID 电量胶囊")
    .inner_size(COLLAPSED_WIDTH_LOGICAL as f64, COLLAPSED_HEIGHT_LOGICAL as f64)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .visible(false)
    .build()
    .map_err(|e| format!("创建任务栏电量胶囊窗口失败: {e}"))?;

    apply_hub_geometry(app, &win, settings, false, None);
    let _ = win.show();
    promote_window_topmost(&win);

    let app_handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => {
            if is_hub_expanded() {
                let elapsed = now_ms().saturating_sub(LAST_EXPAND_TOGGLE_MS.load(Ordering::Acquire));
                if elapsed > 180 {
                    let _ = set_hub_expanded(&app_handle, false, None);
                }
            }
        }
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => {
            HUB_EXPANDED.store(false, Ordering::Release);
        }
        _ => {}
    });

    Ok(())
}

pub fn close_hub_window(app: &tauri::AppHandle) {
    HUB_EXPANDED.store(false, Ordering::Release);
    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        let _ = win.destroy();
    }
}

pub fn refresh_hub_geometry_if_open(app: &tauri::AppHandle, settings: &TaskbarHubSettings) {
    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        apply_hub_geometry(app, &win, settings, is_hub_expanded(), None);
    }
}

pub fn set_hub_expanded(
    app: &tauri::AppHandle,
    expanded: bool,
    panel_height: Option<u32>,
) -> Result<bool, String> {
    let settings = crate::portable_data_dir()
        .map(|d| load_settings(&d))
        .unwrap_or_default();

    HUB_EXPANDED.store(expanded, Ordering::Release);
    LAST_EXPAND_TOGGLE_MS.store(now_ms(), Ordering::Release);

    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        apply_hub_geometry(app, &win, &settings, expanded, panel_height);
        if expanded {
            let _ = win.set_focus();
        }
        dispatch_hub_expanded_state(app, expanded);
    }

    Ok(expanded)
}

pub fn show_main_window(app: &tauri::AppHandle) -> Result<(), String> {
    if let Some(main_win) = app.get_webview_window("main") {
        let _ = main_win.unminimize();
        let _ = main_win.show();
        let _ = main_win.set_focus();
        Ok(())
    } else {
        Err("未找到 LumenHID 主窗口".to_string())
    }
}

pub fn open_device_from_hub(
    app: &tauri::AppHandle,
    device_id: &str,
    category: &str,
) -> Result<(), String> {
    let _ = set_hub_expanded(app, false, None);
    show_main_window(app)?;

    if let Some(main_win) = app.get_webview_window("main") {
        let payload = serde_json::json!({
            "deviceId": device_id,
            "category": category,
        });
        let js = format!(
            "window.dispatchEvent(new CustomEvent('lumen-hub-navigate', {{ detail: {payload} }}));"
        );
        let _ = main_win.eval(&js);
    }
    Ok(())
}

pub fn request_full_exit(app: &tauri::AppHandle) {
    mark_allow_exit();
    close_hub_window(app);
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_sanitize_clamps_bounds_and_normalizes_enums() {
        let dirty = TaskbarHubSettings {
            enabled: true,
            strategy: "unexpected".to_string(),
            refresh_interval_secs: 42,
            keep_running_on_close: true,
            auto_start: false,
            offset_right_px: 2000,
            theme: "neon".to_string(),
        };
        let clean = dirty.sanitized();
        assert_eq!(clean.strategy, "lowest");
        assert_eq!(clean.refresh_interval_secs, 30);
        assert_eq!(clean.offset_right_px, 900);
        assert_eq!(clean.theme, "auto");

        let carousel = TaskbarHubSettings {
            strategy: "carousel".to_string(),
            refresh_interval_secs: 15,
            offset_right_px: 10,
            theme: "dark".to_string(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(carousel.strategy, "carousel");
        assert_eq!(carousel.refresh_interval_secs, 15);
        assert_eq!(carousel.offset_right_px, 40);
        assert_eq!(carousel.theme, "dark");
    }

    #[test]
    fn settings_roundtrip_persists_to_hub_settings_json() {
        let dir = std::env::temp_dir().join(format!("lumenhid_hub_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let initial = load_settings(&dir);
        assert!(!initial.enabled);
        assert_eq!(initial.refresh_interval_secs, 30);

        let saved = save_settings(
            &dir,
            TaskbarHubSettings {
                enabled: true,
                strategy: "carousel".to_string(),
                refresh_interval_secs: 60,
                keep_running_on_close: false,
                auto_start: true,
                offset_right_px: 260,
                theme: "light".to_string(),
            },
        )
        .expect("save settings succeeds");

        assert!(saved.enabled);
        let reloaded = load_settings(&dir);
        assert_eq!(reloaded, saved);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_hub_rect_preserves_bottom_right_anchor_across_dpi_scales() {
        for scale in [1.0_f64, 1.25, 1.5, 2.0] {
            let screen_w = (1920.0 * scale).round() as i32;
            let screen_h = (1080.0 * scale).round() as i32;
            let tb_h = (48.0 * scale).round() as i32;
            let taskbar = WinRect {
                left: 0,
                top: screen_h - tb_h,
                right: screen_w,
                bottom: screen_h,
            };

            let (cx, cy, cw, ch) = compute_hub_rect(
                taskbar,
                screen_w,
                screen_h,
                scale,
                220,
                false,
                DEFAULT_EXPANDED_HEIGHT_LOGICAL,
            );
            let (ex, ey, ew, eh) = compute_hub_rect(
                taskbar,
                screen_w,
                screen_h,
                scale,
                220,
                true,
                DEFAULT_EXPANDED_HEIGHT_LOGICAL,
            );

            // Bottom-right anchor must remain identical so the taskbar capsule never jumps
            assert_eq!(cx + cw as i32, ex + ew as i32);
            assert_eq!(cy + ch as i32, ey + eh as i32);
            assert!(ew > cw);
            assert!(eh > ch);
            assert!(ex >= 0);
            assert!(ey >= 0);
        }
    }
}
