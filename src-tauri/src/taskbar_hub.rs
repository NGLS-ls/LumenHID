use crate::protocols::TelemetryEvent;
use crate::vendor_protocols::DiscoveredPeripheral;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

pub const HUB_WINDOW_LABEL: &str = "battery-hub";
pub const TRAY_ICON_ID: &str = "lumen-battery-tray";
pub const MENU_OPEN_MAIN: &str = "tray_open_main";
pub const MENU_REFRESH: &str = "tray_refresh";
pub const MENU_TOGGLE_MODE: &str = "tray_toggle_mode";
pub const MENU_EXIT: &str = "tray_exit";

pub const COLLAPSED_WIDTH_LOGICAL: u32 = 108;
pub const COLLAPSED_HEIGHT_LOGICAL: u32 = 36;
pub const EXPANDED_WIDTH_LOGICAL: u32 = 332;
pub const DEFAULT_EXPANDED_HEIGHT_LOGICAL: u32 = 400;

static HUB_EXPANDED: AtomicBool = AtomicBool::new(false);
static ALLOW_EXIT: AtomicBool = AtomicBool::new(false);
static HUB_KEEP_ALIVE_SPAWNED: AtomicBool = AtomicBool::new(false);
static HIDDEN_FOR_FULLSCREEN: AtomicBool = AtomicBool::new(false);
static LAST_EXPAND_TOGGLE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_TRAY_CLICK_X: AtomicI32 = AtomicI32::new(-1);

#[derive(Debug, Clone)]
struct TraySummaryCache {
    percent: Option<u8>,
    charging: bool,
    tooltip: String,
    devices_map: HashMap<String, (String, Option<u8>, bool)>,
}

impl Default for TraySummaryCache {
    fn default() -> Self {
        Self {
            percent: None,
            charging: false,
            tooltip: "LumenHID 外设电量（点击查看详情）".to_string(),
            devices_map: HashMap::new(),
        }
    }
}

static TRAY_CACHE: OnceLock<Mutex<TraySummaryCache>> = OnceLock::new();

fn tray_cache_lock() -> &'static Mutex<TraySummaryCache> {
    TRAY_CACHE.get_or_init(|| Mutex::new(TraySummaryCache::default()))
}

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
    /// "tray" = Windows native system tray icon (zero tab overlap & OS-native fullscreen behavior)
    /// "capsule" = always-on-top floating pill over taskbar (auto-hides during fullscreen)
    pub display_mode: String,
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
            display_mode: "tray".to_string(),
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
        self.display_mode = match self.display_mode.trim() {
            "capsule" => "capsule".to_string(),
            _ => "tray".to_string(),
        };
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

/// Computes the exact physical `(x, y, width, height)` for floating `capsule` mode.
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

/// Computes the exact physical `(x, y, width, height, caret_right_logical)` for the popover
/// anchored directly above the clicked Windows system tray icon.
pub fn compute_tray_popover_rect(
    taskbar: WinRect,
    screen_w: i32,
    screen_h: i32,
    scale: f64,
    click_x_physical: Option<i32>,
    expanded_height_logical: u32,
) -> (i32, i32, u32, u32, i32) {
    let scale = if scale.is_finite() && scale > 0.25 {
        scale
    } else {
        1.0
    };
    let w = ((EXPANDED_WIDTH_LOGICAL as f64) * scale).round() as i32;
    let exp_h = expanded_height_logical.clamp(240, 520);
    let h = ((exp_h as f64) * scale).round() as i32;
    let w_clamped = w.max(1).min(screen_w.max(w));
    let h_clamped = h.max(1).min(screen_h.max(h));
    let margin = (8.0 * scale).round() as i32;
    let gap_above_tb = (6.0 * scale).round() as i32;

    let target_center_x = click_x_physical
        .filter(|&cx| cx > 0)
        .unwrap_or_else(|| taskbar.right - (120.0 * scale).round() as i32);

    let max_x = (screen_w - w_clamped - margin).max(0);
    let x = (target_center_x - (w_clamped / 2)).clamp(margin.min(max_x), max_x);
    let y = (taskbar.top - gap_above_tb - h_clamped).clamp(margin.min((screen_h - h_clamped).max(0)), (screen_h - h_clamped).max(0));

    let dist_from_right_logical = (((x + w_clamped) - target_center_x) as f64 / scale).round() as i32;
    let caret_right_logical = dist_from_right_logical.clamp(24, (EXPANDED_WIDTH_LOGICAL as i32) - 36);

    (x, y, w_clamped as u32, h_clamped as u32, caret_right_logical)
}

const FONT_5X7: [(char, [u8; 7]); 11] = [
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111]),
    ('3', [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
    ('6', [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
    ('-', [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000]),
];

const FONT_3X5: [(char, [u8; 5]); 2] = [
    ('1', [0b010, 0b110, 0b010, 0b010, 0b111]),
    ('0', [0b111, 0b101, 0b101, 0b101, 0b111]),
];

fn lookup_5x7(ch: char) -> [u8; 7] {
    FONT_5X7
        .iter()
        .find(|(c, _)| *c == ch)
        .map(|(_, g)| *g)
        .unwrap_or([0; 7])
}

fn lookup_3x5(ch: char) -> [u8; 5] {
    FONT_3X5
        .iter()
        .find(|(c, _)| *c == ch)
        .map(|(_, g)| *g)
        .unwrap_or([0; 5])
}

fn blend_pixel(rgba: &mut [u8], x: usize, y: usize, size: usize, color: [u8; 4]) {
    if x >= size || y >= size || color[3] == 0 {
        return;
    }
    let idx = (y * size + x) * 4;
    let a = color[3] as f32 / 255.0;
    let inv = 1.0 - a;
    rgba[idx] = ((color[0] as f32 * a) + (rgba[idx] as f32 * inv)).round() as u8;
    rgba[idx + 1] = ((color[1] as f32 * a) + (rgba[idx + 1] as f32 * inv)).round() as u8;
    rgba[idx + 2] = ((color[2] as f32 * a) + (rgba[idx + 2] as f32 * inv)).round() as u8;
    let out_a = color[3].max(rgba[idx + 3]);
    rgba[idx + 3] = out_a;
}

/// Renders a crisp 32x32 RGBA rounded badge showing the battery percentage directly inside
/// the native Windows system tray without occupying any taskbar app-tab space.
pub fn render_tray_battery_icon(percent: Option<u8>, charging: bool) -> Image<'static> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let fill: [u8; 3] = if charging {
        [22, 163, 74] // Emerald green when charging
    } else {
        match percent {
            Some(p) if p <= 20 => [225, 29, 72],  // Crimson low-battery alert
            Some(p) if p <= 40 => [217, 119, 6],  // Amber warning
            Some(_) => [15, 118, 110],            // LumenHID teal normal
            None => [71, 85, 105],                // Slate unknown
        }
    };

    // Draw 30x30 rounded badge at (1..31, 1..31) with radius 7px + subtle 1px border rim
    let r = 7.0_f32;
    let c0 = 1.0_f32 + r;
    let c1 = 30.0_f32 - r;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let nx = fx.clamp(c0, c1);
            let ny = fy.clamp(c0, c1);
            let dist = ((fx - nx).powi(2) + (fy - ny).powi(2)).sqrt();
            if dist <= r + 0.6 {
                let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
                let alpha = (coverage * 255.0).round() as u8;
                let is_rim = dist >= r - 1.05;
                let idx = (y * SIZE + x) * 4;
                if is_rim {
                    // Subtle crisp white border so badge pops cleanly on dark & light Win11 taskbars
                    let rim_mix = 0.26_f32;
                    rgba[idx] = ((fill[0] as f32) * (1.0 - rim_mix) + 255.0 * rim_mix).round() as u8;
                    rgba[idx + 1] = ((fill[1] as f32) * (1.0 - rim_mix) + 255.0 * rim_mix).round() as u8;
                    rgba[idx + 2] = ((fill[2] as f32) * (1.0 - rim_mix) + 255.0 * rim_mix).round() as u8;
                } else {
                    rgba[idx] = fill[0];
                    rgba[idx + 1] = fill[1];
                    rgba[idx + 2] = fill[2];
                }
                rgba[idx + 3] = alpha;
            }
        }
    }

    // Bottom progress strip (x: 5..27, y: 25..28)
    let bar_x0 = 5usize;
    let bar_w = 22usize;
    let pct_val = percent.unwrap_or(0).min(100) as usize;
    let active_w = if percent.is_some() {
        ((bar_w * pct_val) + 50) / 100
    } else {
        0
    };
    for y in 25..28 {
        for dx in 0..bar_w {
            let color = if dx < active_w.max(if pct_val > 0 { 2 } else { 0 }) {
                if charging {
                    [253, 224, 71, 245]
                } else {
                    [255, 255, 255, 235]
                }
            } else {
                [0, 0, 0, 72]
            };
            blend_pixel(&mut rgba, bar_x0 + dx, y, SIZE, color);
        }
    }

    // Charging dot indicator in top-right corner when plugged in
    if charging {
        for dy in 4..9 {
            for dx in 24..29 {
                let d2 = (dx as i32 - 26).pow(2) + (dy as i32 - 6).pow(2);
                if d2 <= 4 {
                    blend_pixel(&mut rgba, dx, dy, SIZE, [253, 224, 71, 255]);
                }
            }
        }
    }

    // Centered crisp white digits
    match percent {
        Some(100) => {
            // Three compact 3x5 digits at 2x scale (6px wide + 1px gap => 20px total, centered at x=6, y=9)
            let chars = ['1', '0', '0'];
            for (ci, ch) in chars.iter().enumerate() {
                let gx = 6 + ci * 7;
                let gy = 10;
                let glyph = lookup_3x5(*ch);
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..3 {
                        if (bits >> (2 - col)) & 1 == 1 {
                            for sy in 0..2 {
                                for sx in 0..2 {
                                    blend_pixel(
                                        &mut rgba,
                                        gx + col * 2 + sx,
                                        gy + row * 2 + sy,
                                        SIZE,
                                        [255, 255, 255, 255],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        Some(p) => {
            let s = p.to_string();
            let chars: Vec<char> = s.chars().collect();
            let total_w = if chars.len() == 1 { 10 } else { 22 };
            let start_x = (SIZE - total_w) / 2;
            let start_y = 7;
            for (ci, ch) in chars.iter().enumerate() {
                let gx = start_x + ci * 12;
                let glyph = lookup_5x7(*ch);
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..5 {
                        if (bits >> (4 - col)) & 1 == 1 {
                            for sy in 0..2 {
                                for sx in 0..2 {
                                    blend_pixel(
                                        &mut rgba,
                                        gx + col * 2 + sx,
                                        start_y + row * 2 + sy,
                                        SIZE,
                                        [255, 255, 255, 255],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        None => {
            let start_x = (SIZE - 22) / 2;
            let start_y = 7;
            for ci in 0..2 {
                let gx = start_x + ci * 12;
                let glyph = lookup_5x7('-');
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..5 {
                        if (bits >> (4 - col)) & 1 == 1 {
                            for sy in 0..2 {
                                for sx in 0..2 {
                                    blend_pixel(
                                        &mut rgba,
                                        gx + col * 2 + sx,
                                        start_y + row * 2 + sy,
                                        SIZE,
                                        [241, 245, 249, 245],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Image::new_owned(rgba, SIZE as u32, SIZE as u32)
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
    const MONITOR_DEFAULTTONEAREST: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NativeRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: NativeRect,
        rc_work: NativeRect,
        dw_flags: u32,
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
        fn GetForegroundWindow() -> isize;
        fn MonitorFromWindow(hwnd: isize, dw_flags: u32) -> isize;
        fn GetMonitorInfoW(hmonitor: isize, lpmi: *mut MonitorInfo) -> i32;
        fn GetClassNameW(hwnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHQueryUserNotificationState(pquns: *mut i32) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn window_class_name(hwnd: isize) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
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

    /// Detects Direct3D exclusive games, presentation mode, HTML5 video fullscreen
    /// (Chrome/Edge/Bilibili/YouTube), and auto-hidden/covered taskbars cleanly.
    pub fn is_fullscreen_app_active(self_hwnd: isize) -> bool {
        unsafe {
            let mut state: i32 = 0;
            if SHQueryUserNotificationState(&mut state) == 0 {
                // QUNS_BUSY (2), QUNS_RUNNING_D3D_FULL_SCREEN (3), QUNS_PRESENTATION_MODE (4)
                if matches!(state, 2..=4) {
                    return true;
                }
            }

            let fg = GetForegroundWindow();
            if fg != 0
                && fg != self_hwnd
                && IsWindowVisible(fg) != 0
                && IsIconic(fg) == 0
            {
                let cls = window_class_name(fg);
                let is_shell_desktop = matches!(
                    cls.as_str(),
                    "Shell_TrayWnd"
                        | "Shell_SecondaryTrayWnd"
                        | "Progman"
                        | "WorkerW"
                        | "Windows.UI.Core.CoreWindow"
                );
                if !is_shell_desktop {
                    let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
                    if hmon != 0 {
                        let mut mi = MonitorInfo {
                            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                            rc_monitor: NativeRect {
                                left: 0,
                                top: 0,
                                right: 0,
                                bottom: 0,
                            },
                            rc_work: NativeRect {
                                left: 0,
                                top: 0,
                                right: 0,
                                bottom: 0,
                            },
                            dw_flags: 0,
                        };
                        let mut wrc = NativeRect {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: 0,
                        };
                        if GetMonitorInfoW(hmon, &mut mi) != 0
                            && GetWindowRect(fg, &mut wrc) != 0
                        {
                            let mon = mi.rc_monitor;
                            if wrc.left <= mon.left + 1
                                && wrc.top <= mon.top + 1
                                && wrc.right >= mon.right - 1
                                && wrc.bottom >= mon.bottom - 1
                            {
                                return true;
                            }
                        }
                    }
                }
            }

            let class_w = to_wide("Shell_TrayWnd");
            let tray_hwnd = FindWindowW(class_w.as_ptr(), std::ptr::null());
            if tray_hwnd != 0 {
                if IsWindowVisible(tray_hwnd) == 0 {
                    return true;
                }
                let mut trc = NativeRect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetWindowRect(tray_hwnd, &mut trc) != 0 {
                    let screen_h = GetSystemMetrics(SM_CYSCREEN).max(600);
                    if trc.top >= screen_h - 4 {
                        return true;
                    }
                }
            }

            false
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

    pub fn is_fullscreen_app_active(_self_hwnd: isize) -> bool {
        false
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

fn monitor_scale(app: &tauri::AppHandle, win: &WebviewWindow) -> f64 {
    app.primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.scale_factor())
        .or_else(|| win.scale_factor().ok())
        .unwrap_or(1.0)
}

fn apply_capsule_geometry(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    settings: &TaskbarHubSettings,
    expanded: bool,
    expanded_height_logical: Option<u32>,
) {
    let scale = monitor_scale(app, win);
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

fn apply_tray_popover_geometry(
    app: &tauri::AppHandle,
    win: &WebviewWindow,
    click_x: Option<i32>,
    expanded_height_logical: Option<u32>,
) -> i32 {
    let scale = monitor_scale(app, win);
    let (screen_w, screen_h, taskbar) = win_api::query_screen_and_taskbar(scale);
    let exp_h = expanded_height_logical.unwrap_or(DEFAULT_EXPANDED_HEIGHT_LOGICAL);
    let (x, y, w, h, caret_right) =
        compute_tray_popover_rect(taskbar, screen_w, screen_h, scale, click_x, exp_h);

    let _ = win.set_size(PhysicalSize::new(w, h));
    let _ = win.set_position(PhysicalPosition::new(x, y));
    promote_window_topmost(win);
    caret_right
}

fn dispatch_hub_state(
    app: &tauri::AppHandle,
    expanded: bool,
    display_mode: &str,
    caret_right_px: Option<i32>,
) {
    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        let payload = serde_json::json!({
            "expanded": expanded,
            "displayMode": display_mode,
            "caretRightPx": caret_right_px,
        });
        let js = format!("window.dispatchEvent(new CustomEvent('lumen-hub-state', {{ detail: {payload} }}));");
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

fn ensure_capsule_guard_loop(app: &tauri::AppHandle) {
    if HUB_KEEP_ALIVE_SPAWNED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let handle = app.clone();
    std::thread::Builder::new()
        .name("lumen-hub-guard".to_string())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(450));
            if ALLOW_EXIT.load(Ordering::Acquire) {
                break;
            }
            let Some(dir) = crate::portable_data_dir().ok() else {
                continue;
            };
            let settings = load_settings(&dir);
            if !settings.enabled || settings.display_mode != "capsule" {
                if HIDDEN_FOR_FULLSCREEN.swap(false, Ordering::AcqRel) {
                    // Reset clean state when not in capsule mode
                }
                continue;
            }

            let Some(win) = handle.get_webview_window(HUB_WINDOW_LABEL) else {
                continue;
            };

            #[cfg(windows)]
            let self_hwnd = win.hwnd().map(|h| h.0 as isize).unwrap_or(0);
            #[cfg(not(windows))]
            let self_hwnd = 0isize;

            let fullscreen = win_api::is_fullscreen_app_active(self_hwnd);
            if fullscreen {
                if !HIDDEN_FOR_FULLSCREEN.load(Ordering::Acquire) {
                    HIDDEN_FOR_FULLSCREEN.store(true, Ordering::Release);
                    if is_hub_expanded() {
                        HUB_EXPANDED.store(false, Ordering::Release);
                        dispatch_hub_state(&handle, false, "capsule", None);
                    }
                    let _ = win.hide();
                }
            } else if HIDDEN_FOR_FULLSCREEN.swap(false, Ordering::AcqRel) {
                apply_capsule_geometry(&handle, &win, &settings, false, None);
                let _ = win.show();
                promote_window_topmost(&win);
            } else if !is_hub_expanded() {
                promote_window_topmost(&win);
            }
        })
        .ok();
}

pub fn ensure_tray_icon(app: &tauri::AppHandle) -> Result<(), String> {
    if let Some(existing) = app.tray_by_id(TRAY_ICON_ID) {
        let _ = existing.set_visible(true);
        return Ok(());
    }

    let open_item = MenuItem::with_id(app, MENU_OPEN_MAIN, "打开 LumenHID 主界面", true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单项失败: {e}"))?;
    let refresh_item = MenuItem::with_id(app, MENU_REFRESH, "立即刷新外设电量", true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单项失败: {e}"))?;
    let mode_item = MenuItem::with_id(
        app,
        MENU_TOGGLE_MODE,
        "切换系统托盘 / 悬浮胶囊模式",
        true,
        None::<&str>,
    )
    .map_err(|e| format!("创建托盘菜单项失败: {e}"))?;
    let exit_item = MenuItem::with_id(app, MENU_EXIT, "完全退出 LumenHID", true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单项失败: {e}"))?;

    let menu = Menu::with_items(app, &[&open_item, &refresh_item, &mode_item, &exit_item])
        .map_err(|e| format!("创建托盘菜单失败: {e}"))?;

    let (init_pct, init_chg, init_tip) = tray_cache_lock()
        .lock()
        .map(|c| (c.percent, c.charging, c.tooltip.clone()))
        .unwrap_or((None, false, "LumenHID 外设电量".to_string()));

    let app_for_click = app.clone();
    TrayIconBuilder::with_id(TRAY_ICON_ID)
        .icon(render_tray_battery_icon(init_pct, init_chg))
        .tooltip(&init_tip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(move |_tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                position,
                ..
            } = event
            {
                let next_expanded = !is_hub_expanded();
                let click_x = position.x.round() as i32;
                LAST_TRAY_CLICK_X.store(click_x, Ordering::Release);
                let _ = set_hub_expanded(&app_for_click, next_expanded, None);
            }
        })
        .build(app)
        .map_err(|e| format!("挂载系统托盘图标失败: {e}"))?;

    Ok(())
}

pub fn remove_tray_icon(app: &tauri::AppHandle) {
    let _ = app.remove_tray_by_id(TRAY_ICON_ID);
}

pub fn update_tray_battery(
    app: &tauri::AppHandle,
    percent: Option<u8>,
    charging: bool,
    tooltip: &str,
) {
    if let Ok(mut cache) = tray_cache_lock().lock() {
        cache.percent = percent;
        cache.charging = charging;
        cache.tooltip = tooltip.to_string();
    }
    if let Some(tray) = app.tray_by_id(TRAY_ICON_ID) {
        let _ = tray.set_icon(Some(render_tray_battery_icon(percent, charging)));
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

pub fn update_tray_from_discovered(app: &tauri::AppHandle, devices: &[DiscoveredPeripheral]) {
    let Ok(mut cache) = tray_cache_lock().lock() else {
        return;
    };
    cache.devices_map.clear();
    for d in devices {
        let key = format!("{}:{}", d.vendor_id, d.product_id);
        cache.devices_map.insert(
            key,
            (d.product_name.clone(), d.battery_percent, d.charging),
        );
    }
    let (pct, chg, tip) = summarize_cache(&cache.devices_map);
    drop(cache);
    update_tray_battery(app, pct, chg, &tip);
}

pub fn update_tray_from_telemetry(app: &tauri::AppHandle, payload: &TelemetryEvent) {
    let Ok(mut cache) = tray_cache_lock().lock() else {
        return;
    };
    let key = format!("{}:{}", payload.vendor_id, payload.product_id);
    cache.devices_map.insert(
        key,
        (
            payload.product_name.clone(),
            payload.battery_percent,
            payload.charging,
        ),
    );
    let (pct, chg, tip) = summarize_cache(&cache.devices_map);
    drop(cache);
    update_tray_battery(app, pct, chg, &tip);
}

fn summarize_cache(
    map: &HashMap<String, (String, Option<u8>, bool)>,
) -> (Option<u8>, bool, String) {
    let mut rows: Vec<&(String, Option<u8>, bool)> = map.values().collect();
    rows.sort_by(|a, b| match (a.1, b.1) {
        (Some(pa), Some(pb)) => pa.cmp(&pb).then_with(|| a.0.cmp(&b.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.0.cmp(&b.0),
    });

    let featured = rows.first().copied();
    let pct = featured.and_then(|r| r.1);
    let chg = featured.map(|r| r.2).unwrap_or(false);

    if rows.is_empty() {
        return (None, false, "LumenHID 外设电量（暂未扫描到外设）".to_string());
    }

    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push("LumenHID 外设电量".to_string());
    for (name, p, c) in rows.iter().take(5) {
        let pct_str = match p {
            Some(v) => format!("{v}%{}", if *c { " ⚡" } else { "" }),
            None => "有线/未知".to_string(),
        };
        lines.push(format!("{name}: {pct_str}"));
    }
    (pct, chg, lines.join("\n"))
}

pub fn handle_tray_menu_event(app: &tauri::AppHandle, menu_id: &str) {
    match menu_id {
        MENU_OPEN_MAIN => {
            let _ = show_main_window(app);
        }
        MENU_REFRESH => {
            for label in ["main", HUB_WINDOW_LABEL] {
                if let Some(win) = app.get_webview_window(label) {
                    let _ = win.eval("window.dispatchEvent(new CustomEvent('lumen-hub-refresh'));");
                }
            }
        }
        MENU_TOGGLE_MODE => {
            if let Ok(dir) = crate::portable_data_dir() {
                let mut settings = load_settings(&dir);
                settings.enabled = true;
                settings.display_mode = if settings.display_mode == "tray" {
                    "capsule".to_string()
                } else {
                    "tray".to_string()
                };
                if let Ok(saved) = save_settings(&dir, settings) {
                    let _ = sync_hub_presentation(app, &saved);
                    broadcast_settings(app, &saved);
                }
            }
        }
        MENU_EXIT => {
            request_full_exit(app);
        }
        _ => {}
    }
}

fn ensure_hub_window_created(
    app: &tauri::AppHandle,
    settings: &TaskbarHubSettings,
    show_immediately: bool,
) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(HUB_WINDOW_LABEL) {
        return Ok(existing);
    }

    HUB_EXPANDED.store(false, Ordering::Release);

    let win = WebviewWindowBuilder::new(
        app,
        HUB_WINDOW_LABEL,
        WebviewUrl::App("index.html?view=battery-hub".into()),
    )
    .title("LumenHID 外设电量")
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
    .map_err(|e| format!("创建任务栏电量窗口失败: {e}"))?;

    if settings.display_mode == "capsule" {
        apply_capsule_geometry(app, &win, settings, false, None);
        if show_immediately && !win_api::is_fullscreen_app_active(0) {
            let _ = win.show();
            promote_window_topmost(&win);
        }
    } else {
        apply_tray_popover_geometry(app, &win, None, None);
    }

    let app_handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => {
            if is_hub_expanded() {
                let elapsed =
                    now_ms().saturating_sub(LAST_EXPAND_TOGGLE_MS.load(Ordering::Acquire));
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

    Ok(win)
}

pub fn sync_hub_presentation(
    app: &tauri::AppHandle,
    settings: &TaskbarHubSettings,
) -> Result<(), String> {
    ensure_capsule_guard_loop(app);

    if !settings.enabled {
        HIDDEN_FOR_FULLSCREEN.store(false, Ordering::Release);
        remove_tray_icon(app);
        close_hub_window(app);
        return Ok(());
    }

    if settings.display_mode == "tray" {
        HIDDEN_FOR_FULLSCREEN.store(false, Ordering::Release);
        ensure_tray_icon(app)?;
        let win = ensure_hub_window_created(app, settings, false)?;
        if is_hub_expanded() {
            let click_x = LAST_TRAY_CLICK_X.load(Ordering::Acquire);
            let caret = apply_tray_popover_geometry(
                app,
                &win,
                (click_x > 0).then_some(click_x),
                None,
            );
            let _ = win.show();
            dispatch_hub_state(app, true, "tray", Some(caret));
        } else {
            let _ = win.hide();
            dispatch_hub_state(app, false, "tray", None);
        }
    } else {
        remove_tray_icon(app);
        let win = ensure_hub_window_created(app, settings, true)?;
        let fullscreen = win_api::is_fullscreen_app_active(0);
        if fullscreen {
            HIDDEN_FOR_FULLSCREEN.store(true, Ordering::Release);
            HUB_EXPANDED.store(false, Ordering::Release);
            let _ = win.hide();
        } else {
            HIDDEN_FOR_FULLSCREEN.store(false, Ordering::Release);
            apply_capsule_geometry(app, &win, settings, is_hub_expanded(), None);
            let _ = win.show();
            promote_window_topmost(&win);
            dispatch_hub_state(app, is_hub_expanded(), "capsule", None);
        }
    }

    Ok(())
}

pub fn close_hub_window(app: &tauri::AppHandle) {
    HUB_EXPANDED.store(false, Ordering::Release);
    if let Some(win) = app.get_webview_window(HUB_WINDOW_LABEL) {
        let _ = win.destroy();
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

    let win = ensure_hub_window_created(app, &settings, expanded || settings.display_mode == "capsule")?;

    if settings.display_mode == "tray" {
        if expanded {
            let click_x = LAST_TRAY_CLICK_X.load(Ordering::Acquire);
            let caret = apply_tray_popover_geometry(
                app,
                &win,
                (click_x > 0).then_some(click_x),
                panel_height,
            );
            let _ = win.show();
            promote_window_topmost(&win);
            let _ = win.set_focus();
            dispatch_hub_state(app, true, "tray", Some(caret));
        } else {
            let _ = win.hide();
            dispatch_hub_state(app, false, "tray", None);
        }
    } else {
        apply_capsule_geometry(app, &win, &settings, expanded, panel_height);
        if !HIDDEN_FOR_FULLSCREEN.load(Ordering::Acquire) {
            let _ = win.show();
            promote_window_topmost(&win);
            if expanded {
                let _ = win.set_focus();
            }
        }
        dispatch_hub_state(app, expanded, "capsule", None);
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
    remove_tray_icon(app);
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
            display_mode: "floating-weird".to_string(),
            strategy: "unexpected".to_string(),
            refresh_interval_secs: 42,
            keep_running_on_close: true,
            auto_start: false,
            offset_right_px: 2000,
            theme: "neon".to_string(),
        };
        let clean = dirty.sanitized();
        assert_eq!(clean.display_mode, "tray");
        assert_eq!(clean.strategy, "lowest");
        assert_eq!(clean.refresh_interval_secs, 30);
        assert_eq!(clean.offset_right_px, 900);
        assert_eq!(clean.theme, "auto");

        let capsule = TaskbarHubSettings {
            display_mode: "capsule".to_string(),
            strategy: "carousel".to_string(),
            refresh_interval_secs: 15,
            offset_right_px: 10,
            theme: "dark".to_string(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(capsule.display_mode, "capsule");
        assert_eq!(capsule.strategy, "carousel");
        assert_eq!(capsule.refresh_interval_secs, 15);
        assert_eq!(capsule.offset_right_px, 40);
        assert_eq!(capsule.theme, "dark");
    }

    #[test]
    fn settings_roundtrip_persists_to_hub_settings_json() {
        let dir = std::env::temp_dir().join(format!("lumenhid_hub_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let initial = load_settings(&dir);
        assert!(!initial.enabled);
        assert_eq!(initial.display_mode, "tray");
        assert_eq!(initial.refresh_interval_secs, 30);

        let saved = save_settings(
            &dir,
            TaskbarHubSettings {
                enabled: true,
                display_mode: "capsule".to_string(),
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
        assert_eq!(saved.display_mode, "capsule");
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

            assert_eq!(cx + cw as i32, ex + ew as i32);
            assert_eq!(cy + ch as i32, ey + eh as i32);
            assert!(ew > cw);
            assert!(eh > ch);
            assert!(ex >= 0);
            assert!(ey >= 0);
        }
    }

    #[test]
    fn compute_tray_popover_rect_clamps_to_screen_and_aligns_caret() {
        let scale = 1.5_f64;
        let screen_w = 2560;
        let screen_h = 1440;
        let taskbar = WinRect {
            left: 0,
            top: 1368,
            right: 2560,
            bottom: 1440,
        };

        let (x, y, w, h, caret_right) = compute_tray_popover_rect(
            taskbar,
            screen_w,
            screen_h,
            scale,
            Some(2500),
            DEFAULT_EXPANDED_HEIGHT_LOGICAL,
        );

        assert!(x >= 0);
        assert!(x + w as i32 <= screen_w);
        assert!(y >= 0);
        assert!(y + h as i32 <= taskbar.top);
        assert!(caret_right >= 24 && caret_right <= (EXPANDED_WIDTH_LOGICAL as i32) - 36);
    }

    #[test]
    fn render_tray_battery_icon_draws_semantic_colors_and_digits() {
        for pct in [Some(4), Some(18), Some(35), Some(82), Some(100), None] {
            let img = render_tray_battery_icon(pct, false);
            assert_eq!(img.width(), 32);
            assert_eq!(img.height(), 32);
            assert_eq!(img.rgba().len(), 32 * 32 * 4);
            // Center-ish glyph area or badge interior should have non-zero alpha
            let center_idx = (16 * 32 + 16) * 4;
            assert!(img.rgba()[center_idx + 3] > 200);
        }

        // Low battery (4%) uses crimson R > G interior
        let low = render_tray_battery_icon(Some(4), false);
        let bg_idx = (5 * 32 + 5) * 4;
        assert!(low.rgba()[bg_idx] > low.rgba()[bg_idx + 1] + 100);

        // Charging uses emerald green + top-right yellow dot
        let chg = render_tray_battery_icon(Some(50), true);
        assert!(chg.rgba()[bg_idx + 1] > chg.rgba()[bg_idx] + 50);
        let dot_idx = (6 * 32 + 26) * 4;
        assert_eq!(chg.rgba()[dot_idx], 253);
        assert_eq!(chg.rgba()[dot_idx + 1], 224);
    }
}
