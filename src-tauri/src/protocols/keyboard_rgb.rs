//! Keyboard RGB capability probing and hardware-safe lighting protocols:
//! - Standard USB HID LampArray (`UsagePage 0x0059 / Usage 0x0001`, excluding motherboard ARGB hubs)
//! - QMK / VIA Raw HID RGB Matrix (`UsagePage 0xFF60 / Usage 0x0061`)
//! - Strict anti-brick enforcement: SinoWealth `0x258A` keyboards (e.g. K98PRO 5.0 BLE `0x258A:0x0040`)
//!   are ALWAYS reported as `available: false` (no writable RGB channel; use physical `Fn` keys).

use crate::audio_reactive;
use crate::protocols::motherboard_argb::{parse_hex_rgb, scale_rgb, VID_ASUS, VID_ASROCK, VID_GC_GIGABYTE, VID_ITE_GIGABYTE};
use crate::safety::HardwareSafetyGuard;
use hidapi::HidApi;
use serde::{Deserialize, Serialize};
use std::ffi::CString;

pub const VID_SINOWEALTH: u16 = 0x258A;

pub const HID_UP_LAMPARRAY: u16 = 0x0059;
pub const HID_U_LAMPARRAY: u16 = 0x0001;
pub const HID_UP_QMK_VIA: u16 = 0xFF60;
pub const HID_U_QMK_VIA: u16 = 0x0061;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyboardRgbCapabilities {
    pub available: bool,
    pub keyboard_name: String,
    pub protocol: String, // "hid_lamparray" | "qmk_via" | "unsupported"
    pub vendor_id: String,
    pub product_id: String,
    pub hid_path: Option<String>,
    pub supports_audio_reactive: bool,
    pub supported_modes: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyboardRgbConfig {
    pub preset_id: String,
    pub mode: String,
    pub primary_color: String,
    pub secondary_color: String,
    pub brightness: u8,
    pub speed: u8,
    pub audio_source_id: Option<String>,
    pub audio_sensitivity: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyboardRgbDispatchResult {
    pub dispatched_to_hardware: bool,
    pub audio_reactive_running: bool,
    pub detail: String,
}

/// Maps LumenHID keyboard RGB modes onto QMK/VIA `id_qmk_rgb_matrix_effect` values.
pub fn qmk_via_effect_id(mode: &str) -> Option<u8> {
    match mode {
        "off" => Some(0),
        "static" | "audio-reactive" => Some(1), // Direct solid color / driven per audio tick
        "breathing" => Some(6),
        "rainbow-wave" => Some(13),
        "cyber-gradient" => Some(16),
        "reactive" => Some(28),
        _ => None,
    }
}

/// Converts 8-bit RGB `[r, g, b]` into QMK HSV `(hue 0..=255, sat 0..=255, val 0..=255)`.
pub fn rgb_to_qmk_hsv(rgb: [u8; 3]) -> (u8, u8, u8) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta < 1e-5 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max - g).abs() < 1e-5 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let h_norm = if h < 0.0 { h + 360.0 } else { h };
    let hue = ((h_norm / 360.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let sat = if max < 1e-5 {
        0
    } else {
        ((delta / max) * 255.0).round().clamp(0.0, 255.0) as u8
    };
    let val = (max * 255.0).round().clamp(0.0, 255.0) as u8;
    (hue, sat, val)
}

/// Builds a 33-byte QMK VIA `id_lighting_set_value` packet (`[0x00, 0x07, 0x03, val_id, ...]`).
pub fn build_qmk_via_rgb_value_packet(value_id: u8, arg1: u8, arg2: u8) -> [u8; 33] {
    let mut pkt = [0u8; 33];
    pkt[0] = 0x00; // Report ID
    pkt[1] = 0x07; // id_lighting_set_value
    pkt[2] = 0x03; // id_qmk_rgb_matrix_channel
    pkt[3] = value_id;
    pkt[4] = arg1;
    pkt[5] = arg2;
    pkt
}

/// Builds a standard USB HID `LampArray` `LampRangeUpdateReport` (`Report ID 0x04`) updating LED range `0..=end_id`.
pub fn build_lamparray_range_update_report(
    lamp_id_start: u16,
    lamp_id_end: u16,
    rgb: [u8; 3],
) -> [u8; 16] {
    let mut pkt = [0u8; 16];
    pkt[0] = 0x04; // LampRangeUpdateReport
    pkt[1] = 0x01; // LampUpdateFlags: LAMP_UPDATE_COMPLETE
    pkt[2..4].copy_from_slice(&lamp_id_start.to_le_bytes());
    pkt[4..6].copy_from_slice(&lamp_id_end.to_le_bytes());
    pkt[6] = rgb[0];
    pkt[7] = rgb[1];
    pkt[8] = rgb[2];
    pkt[9] = 0xFF; // Gain / Intensity
    pkt
}

/// Builds USB HID `LampArrayControlReport` (`Report ID 0x06`, `autonomous = 0|1`).
pub fn build_lamparray_control_report(autonomous_mode: bool) -> [u8; 2] {
    [0x06, u8::from(autonomous_mode)]
}

pub fn validate_keyboard_rgb_packet(protocol: &str, pkt: &[u8]) -> Result<(), String> {
    match protocol {
        "qmk_via" => {
            if pkt.len() != 33 || pkt[0] != 0x00 || pkt[1] != 0x07 || pkt[2] != 0x03 {
                return Err("安全护栏拦截：QMK VIA RGB 指令头非法".to_string());
            }
            if !matches!(pkt[3], 1..=4) {
                return Err(format!("安全护栏拦截：未授权的 QMK VIA value_id {}", pkt[3]));
            }
            Ok(())
        }
        "hid_lamparray" => {
            if pkt.is_empty() || !matches!(pkt[0], 0x04 | 0x06) {
                return Err("安全护栏拦截：LampArray Feature Report ID 非法".to_string());
            }
            Ok(())
        }
        other => Err(format!("安全护栏拦截：不支持的键盘 RGB 协议 {other}")),
    }
}

fn is_motherboard_vid(vid: u16) -> bool {
    matches!(
        vid,
        VID_ASUS | VID_ITE_GIGABYTE | VID_GC_GIGABYTE | VID_ASROCK
    )
}

/// Strictly read-only capability detection for attached physical keyboards.
pub fn probe_keyboard_rgb_capabilities(api: &HidApi) -> KeyboardRgbCapabilities {
    let mut fallback_kbd_name: Option<(String, u16, u16)> = None;
    let mut sinowealth_info: Option<(String, u16, u16)> = None;

    for info in api.device_list() {
        let vid = info.vendor_id();
        let pid = info.product_id();
        let upg = info.usage_page();
        let usage = info.usage();
        let path = info.path().to_string_lossy().to_string();
        let prod = info
            .product_string()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.chars().all(|c| c.is_ascii_digit() || c == '.'));

        if vid == VID_SINOWEALTH {
            let name = prod.clone().unwrap_or_else(|| {
                if pid == 0x0040 {
                    "K98PRO 5.0 机械键盘".to_string()
                } else {
                    "SinoWealth 0x258A 键盘".to_string()
                }
            });
            sinowealth_info = Some((name, vid, pid));
            continue;
        }

        if is_motherboard_vid(vid) {
            continue;
        }

        // Standard HID LampArray (Microsoft Dynamic Lighting) keyboard interface
        if upg == HID_UP_LAMPARRAY && usage == HID_U_LAMPARRAY {
            let name = prod.unwrap_or_else(|| "HID LampArray RGB 键盘".to_string());
            return KeyboardRgbCapabilities {
                available: true,
                keyboard_name: name,
                protocol: "hid_lamparray".to_string(),
                vendor_id: format!("0x{vid:04X}"),
                product_id: format!("0x{pid:04X}"),
                hid_path: Some(path),
                supports_audio_reactive: true,
                supported_modes: vec![
                    "rainbow-wave",
                    "static",
                    "breathing",
                    "cyber-gradient",
                    "reactive",
                    "audio-reactive",
                    "off",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                reason: "检测到标准 USB HID LampArray (UsagePage 0x0059) 键盘灯控通道，支持主题预设与系统声音律动。"
                    .to_string(),
            };
        }

        // QMK / VIA Raw HID RGB Matrix
        if upg == HID_UP_QMK_VIA && usage == HID_U_QMK_VIA {
            let name = prod.unwrap_or_else(|| "QMK / VIA RGB 键盘".to_string());
            return KeyboardRgbCapabilities {
                available: true,
                keyboard_name: name,
                protocol: "qmk_via".to_string(),
                vendor_id: format!("0x{vid:04X}"),
                product_id: format!("0x{pid:04X}"),
                hid_path: Some(path),
                supports_audio_reactive: true,
                supported_modes: vec![
                    "rainbow-wave",
                    "static",
                    "breathing",
                    "cyber-gradient",
                    "reactive",
                    "audio-reactive",
                    "off",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                reason: "检测到 QMK / VIA Raw HID (0xFF60:0x0061) 通道，支持预置主题切换与随系统声音律动。"
                    .to_string(),
            };
        }

        if upg == 0x0001 && usage == 0x0006 && fallback_kbd_name.is_none() {
            if let Some(p) = prod {
                fallback_kbd_name = Some((p, vid, pid));
            }
        }
    }

    if let Some((name, vid, pid)) = sinowealth_info {
        return KeyboardRgbCapabilities {
            available: false,
            keyboard_name: name.clone(),
            protocol: "unsupported".to_string(),
            vendor_id: format!("0x{vid:04X}"),
            product_id: format!("0x{pid:04X}"),
            hid_path: None,
            supports_audio_reactive: false,
            supported_modes: Vec::new(),
            reason: format!(
                "已检测 {name}（0x{vid:04X}:0x{pid:04X}）：当前通道无标准 HID LampArray / QMK VIA 可写灯控接口（Out=0 / Feat=0），且受 0x258A 防变砖保护锁定，无法软控真实背光（请使用键盘 Fn 组合键切灯效；接入支持 LampArray 或 QMK VIA 的键盘时将自动出现 RGB 栏）。"
            ),
        };
    }

    let (name, vid, pid) = fallback_kbd_name.unwrap_or_else(|| ("当前键盘".to_string(), 0, 0));
    KeyboardRgbCapabilities {
        available: false,
        keyboard_name: name.clone(),
        protocol: "unsupported".to_string(),
        vendor_id: format!("0x{vid:04X}"),
        product_id: format!("0x{pid:04X}"),
        hid_path: None,
        supports_audio_reactive: false,
        supported_modes: Vec::new(),
        reason: format!(
            "已检测 {name}：未发现标准 USB HID LampArray (0x0059) 或 QMK/VIA (0xFF60) 键盘灯控接口，已自动隐藏键盘 RGB 栏。"
        ),
    }
}

fn write_single_keyboard_rgb(
    api: &HidApi,
    caps: &KeyboardRgbCapabilities,
    protocol: &str,
    path: &str,
    mode: &str,
    rgb: [u8; 3],
    brightness: u8,
    speed: u8,
) -> Result<(), String> {
    let vid = u16::from_str_radix(caps.vendor_id.trim_start_matches("0x"), 16).unwrap_or(0);
    let pid = u16::from_str_radix(caps.product_id.trim_start_matches("0x"), 16).unwrap_or(0);
    HardwareSafetyGuard::check_write_allowed(vid, pid, &format!("keyboard_rgb_{protocol}"))?;

    let c_path = CString::new(path).map_err(|_| "键盘 RGB HID 路径非法".to_string())?;
    let dev = api
        .open_path(c_path.as_c_str())
        .map_err(|e| format!("打开键盘 RGB 接口失败: {e}"))?;

    match protocol {
        "qmk_via" => {
            let eff_id = qmk_via_effect_id(mode).ok_or_else(|| format!("未知 QMK 灯效: {mode}"))?;
            let (hue, sat, val) = rgb_to_qmk_hsv(rgb);
            let scaled_val = ((val as u16 * brightness.min(100) as u16) / 100) as u8;
            let spd = ((speed.min(100) as u16 * 255) / 100) as u8;

            let pkts = [
                build_qmk_via_rgb_value_packet(2, eff_id, 0),      // Effect
                build_qmk_via_rgb_value_packet(1, scaled_val, 0),  // Brightness
                build_qmk_via_rgb_value_packet(3, spd, 0),         // Speed
                build_qmk_via_rgb_value_packet(4, hue, sat),       // Color
            ];
            for pkt in pkts {
                validate_keyboard_rgb_packet("qmk_via", &pkt)?;
                dev.write(&pkt)
                    .map_err(|e| format!("写入 QMK VIA RGB 失败: {e}"))?;
            }
            Ok(())
        }
        "hid_lamparray" => {
            if mode == "off" {
                let off_pkt = build_lamparray_range_update_report(0, 127, [0, 0, 0]);
                validate_keyboard_rgb_packet("hid_lamparray", &off_pkt)?;
                dev.send_feature_report(&off_pkt)
                    .map_err(|e| format!("熄灭 LampArray 失败: {e}"))?;
                return Ok(());
            }
            let autonomous = !matches!(mode, "static" | "audio-reactive" | "cyber-gradient");
            let ctrl = build_lamparray_control_report(autonomous);
            validate_keyboard_rgb_packet("hid_lamparray", &ctrl)?;
            dev.send_feature_report(&ctrl)
                .map_err(|e| format!("切换 LampArray 控制模式失败: {e}"))?;

            if !autonomous {
                let upd = build_lamparray_range_update_report(0, 127, scale_rgb(rgb, brightness));
                validate_keyboard_rgb_packet("hid_lamparray", &upd)?;
                dev.send_feature_report(&upd)
                    .map_err(|e| format!("写入 LampArray 灯珠失败: {e}"))?;
            }
            Ok(())
        }
        other => Err(format!("不支持的键盘 RGB 协议: {other}")),
    }
}

pub fn apply_keyboard_rgb_config(
    api: &HidApi,
    caps: &KeyboardRgbCapabilities,
    cfg: &KeyboardRgbConfig,
) -> Result<KeyboardRgbDispatchResult, String> {
    if !caps.available {
        audio_reactive::stop_audio_reactive_loop();
        return Ok(KeyboardRgbDispatchResult {
            dispatched_to_hardware: false,
            audio_reactive_running: false,
            detail: caps.reason.clone(),
        });
    }

    let path = caps
        .hid_path
        .clone()
        .ok_or_else(|| "缺少键盘 RGB HID 路径".to_string())?;
    let base_rgb = parse_hex_rgb(&cfg.primary_color);
    let peak_rgb = parse_hex_rgb(&cfg.secondary_color);

    if cfg.mode == "audio-reactive" {
        let caps_bg = caps.clone();
        let path_bg = path.clone();
        let sensitivity = cfg.audio_sensitivity;
        let brightness = cfg.brightness;

        // Validate safety gate upfront synchronously
        write_single_keyboard_rgb(
            api,
            caps,
            &caps.protocol,
            &path,
            "audio-reactive",
            base_rgb,
            brightness,
            cfg.speed,
        )?;

        audio_reactive::start_audio_reactive_loop(
            cfg.audio_source_id.clone(),
            40,
            std::sync::Arc::new(move |level| {
                let reactive_rgb =
                    audio_reactive::compute_reactive_rgb(base_rgb, peak_rgb, level, sensitivity, 100);
                if let Ok(bg_api) = HidApi::new() {
                    let _ = write_single_keyboard_rgb(
                        &bg_api,
                        &caps_bg,
                        &caps_bg.protocol,
                        &path_bg,
                        "audio-reactive",
                        reactive_rgb,
                        brightness,
                        50,
                    );
                }
            }),
        );

        return Ok(KeyboardRgbDispatchResult {
            dispatched_to_hardware: true,
            audio_reactive_running: true,
            detail: format!("已开启 {} 随系统声音实时律动（25 FPS CoreAudio 采样）", caps.keyboard_name),
        });
    }

    audio_reactive::stop_audio_reactive_loop();
    write_single_keyboard_rgb(
        api,
        caps,
        &caps.protocol,
        &path,
        &cfg.mode,
        base_rgb,
        cfg.brightness,
        cfg.speed,
    )?;

    Ok(KeyboardRgbDispatchResult {
        dispatched_to_hardware: true,
        audio_reactive_running: false,
        detail: format!("已同步键盘 RGB 灯效（{}）至 {}", cfg.mode, caps.keyboard_name),
    })
}

pub fn reset_keyboard_rgb_default(
    api: &HidApi,
    caps: &KeyboardRgbCapabilities,
) -> Result<KeyboardRgbDispatchResult, String> {
    audio_reactive::stop_audio_reactive_loop();
    let default_cfg = KeyboardRgbConfig {
        preset_id: "kb-rainbow-wave".to_string(),
        mode: "rainbow-wave".to_string(),
        primary_color: "#2B6B68".to_string(),
        secondary_color: "#38BDF8".to_string(),
        brightness: 80,
        speed: 55,
        audio_source_id: None,
        audio_sensitivity: 75,
    };
    apply_keyboard_rgb_config(api, caps, &default_cfg)
}

pub fn shutdown() {
    audio_reactive::stop_audio_reactive_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_validates_qmk_via_and_lamparray_packets() {
        let pkt = build_qmk_via_rgb_value_packet(2, 13, 0);
        assert_eq!(pkt.len(), 33);
        assert!(validate_keyboard_rgb_packet("qmk_via", &pkt).is_ok());

        let mut bad_qmk = pkt;
        bad_qmk[3] = 99;
        assert!(validate_keyboard_rgb_packet("qmk_via", &bad_qmk).is_err());

        let lamp = build_lamparray_range_update_report(0, 127, [0x2B, 0x6B, 0x68]);
        assert!(validate_keyboard_rgb_packet("hid_lamparray", &lamp).is_ok());

        let (h, s, v) = rgb_to_qmk_hsv([255, 0, 0]);
        assert_eq!((h, s, v), (0, 255, 255));
    }

    #[test]
    #[ignore = "Read-only live keyboard RGB capability probe"]
    fn live_readonly_probe_keyboard_rgb() {
        let api = HidApi::new().expect("HidApi init failed");
        let caps = probe_keyboard_rgb_capabilities(&api);
        println!("Live Keyboard RGB Capabilities: {caps:#?}");
        // Connected K98PRO 5.0 (0x258A:0x0040) has no writable LampArray/VIA RGB channel
        if caps.vendor_id == "0x258A" {
            assert!(!caps.available);
        }
    }
}
