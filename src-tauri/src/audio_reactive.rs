//! System audio endpoint enumerator and real-time peak meter via Windows CoreAudio COM FFI.
//! Zero external crate dependencies; strictly read-only on Windows audio devices.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioSourceInfo {
    pub id: String,
    pub name: String,
    pub direction: String, // "output" | "input"
    pub is_default: bool,
}

static REACTIVE_RUNNING: AtomicBool = AtomicBool::new(false);
static REACTIVE_GEN: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub fn is_audio_reactive_running() -> bool {
    REACTIVE_RUNNING.load(Ordering::Acquire)
}

pub fn stop_audio_reactive_loop() {
    REACTIVE_GEN.fetch_add(1, Ordering::AcqRel);
    REACTIVE_RUNNING.store(false, Ordering::Release);
}

pub fn start_audio_reactive_loop(
    device_id: Option<String>,
    interval_ms: u64,
    on_level: Arc<dyn Fn(f32) + Send + Sync>,
) {
    let gen = REACTIVE_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    REACTIVE_RUNNING.store(true, Ordering::Release);
    let step_ms = interval_ms.clamp(25, 200);

    std::thread::spawn(move || {
        let mut smoothed = 0.0f32;
        while REACTIVE_GEN.load(Ordering::Acquire) == gen
            && REACTIVE_RUNNING.load(Ordering::Acquire)
        {
            if let Some(peak) = sample_audio_source_peak(device_id.as_deref()) {
                // Fast attack, smooth decay for pleasing keyboard LED beat response
                if peak > smoothed {
                    smoothed = peak;
                } else {
                    smoothed = smoothed * 0.72 + peak * 0.28;
                }
                on_level(smoothed.clamp(0.0, 1.0));
            }
            std::thread::sleep(Duration::from_millis(step_ms));
        }
    });
}

/// Pure RGB synthesizer mapping normalized audio peak (`0.0..=1.0`), sensitivity (`20..=100`),
/// and user brightness (`10..=100`) between `base` (ambient floor) and `peak` (beat flash).
pub fn compute_reactive_rgb(
    base: [u8; 3],
    peak: [u8; 3],
    level: f32,
    sensitivity: u8,
    brightness: u8,
) -> [u8; 3] {
    let sens = (sensitivity.clamp(10, 200) as f32) / 100.0;
    let t = (level.clamp(0.0, 1.0) * sens * 1.45).clamp(0.0, 1.0);
    let intensity = 0.22 + 0.78 * t;
    let bright_scale = (brightness.min(100) as f32) / 100.0;

    let mix = |a: u8, b: u8| -> u8 {
        let blended = a as f32 + (b as f32 - a as f32) * t;
        (blended * intensity * bright_scale).round().clamp(0.0, 255.0) as u8
    };
    [
        mix(base[0], peak[0]),
        mix(base[1], peak[1]),
        mix(base[2], peak[2]),
    ]
}

#[cfg(windows)]
mod win_audio {
    use super::AudioSourceInfo;
    use core::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct PropertyKey {
        fmtid: Guid,
        pid: u32,
    }

    #[repr(C)]
    struct PropVariant {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        ptr_val: *mut u16,
        extra: usize,
    }

    const CLSCTX_ALL: u32 = 0x17;
    const COINIT_MULTITHREADED: u32 = 0x0;
    const DEVICE_STATE_ACTIVE: u32 = 0x1;
    const STGM_READ: u32 = 0x0;
    const E_RENDER: u32 = 0;
    const E_CAPTURE: u32 = 1;
    const E_CONSOLE: u32 = 0;
    const VT_LPWSTR: u16 = 31;

    const CLSID_MM_DEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xBCDE_0395,
        data2: 0xE52F,
        data3: 0x467C,
        data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };
    const IID_IMM_DEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xA956_64D2,
        data2: 0x9614,
        data3: 0x4F35,
        data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };
    const IID_IAUDIO_METER_INFORMATION: Guid = Guid {
        data1: 0xC022_16F6,
        data2: 0x8C67,
        data3: 0x4B5B,
        data4: [0x9D, 0x00, 0xD0, 0x08, 0xE7, 0x3E, 0x00, 0x64],
    };
    const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
        fmtid: Guid {
            data1: 0xA45C_254E,
            data2: 0xDF1C,
            data3: 0x4EFD,
            data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
        },
        pid: 14,
    };

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
        fn PropVariantClear(pvar: *mut PropVariant) -> i32;
    }

    unsafe fn com_vtable(obj: *mut c_void) -> *const *const c_void {
        *(obj as *const *const *const c_void)
    }

    unsafe fn release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        let vt = com_vtable(obj);
        let rel: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
        rel(obj);
    }

    unsafe fn read_wide_ptr(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 && len < 512 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }

    unsafe fn ensure_com_init() {
        // S_OK (0), S_FALSE (1), or RPC_E_CHANGED_MODE (0x80010106) are all usable states
        let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
    }

    unsafe fn create_enumerator() -> Option<*mut c_void> {
        ensure_com_init();
        let mut enum_ptr: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enum_ptr,
        );
        if hr < 0 || enum_ptr.is_null() {
            None
        } else {
            Some(enum_ptr)
        }
    }

    unsafe fn get_device_id(dev: *mut c_void) -> Option<String> {
        let vt = com_vtable(dev);
        let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            std::mem::transmute(*vt.add(5));
        let mut id_ptr: *mut u16 = std::ptr::null_mut();
        if get_id(dev, &mut id_ptr) < 0 || id_ptr.is_null() {
            return None;
        }
        let id = read_wide_ptr(id_ptr);
        CoTaskMemFree(id_ptr as *mut c_void);
        if id.is_empty() {
            None
        } else {
            Some(id)
        }
    }

    unsafe fn get_device_friendly_name(dev: *mut c_void) -> Option<String> {
        let vt = com_vtable(dev);
        let open_store: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vt.add(4));
        let mut store: *mut c_void = std::ptr::null_mut();
        if open_store(dev, STGM_READ, &mut store) < 0 || store.is_null() {
            return None;
        }

        let svt = com_vtable(store);
        let get_val: extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 =
            std::mem::transmute(*svt.add(5));
        let mut pv = PropVariant {
            vt: 0,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            ptr_val: std::ptr::null_mut(),
            extra: 0,
        };
        let name = if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 && pv.vt == VT_LPWSTR
        {
            let s = read_wide_ptr(pv.ptr_val);
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        } else {
            None
        };
        let _ = PropVariantClear(&mut pv);
        release(store);
        name
    }

    unsafe fn get_default_endpoint_id(enum_ptr: *mut c_void, data_flow: u32) -> Option<String> {
        let vt = com_vtable(enum_ptr);
        let get_def: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vt.add(4));
        let mut dev: *mut c_void = std::ptr::null_mut();
        if get_def(enum_ptr, data_flow, E_CONSOLE, &mut dev) < 0 || dev.is_null() {
            return None;
        }
        let id = get_device_id(dev);
        release(dev);
        id
    }

    pub fn list_system_audio_sources() -> Vec<AudioSourceInfo> {
        unsafe {
            let Some(enum_ptr) = create_enumerator() else {
                return Vec::new();
            };
            let vt = com_vtable(enum_ptr);
            let enum_endpoints: extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*vt.add(3));

            let mut results = Vec::new();
            for (flow, dir_label) in [(E_RENDER, "output"), (E_CAPTURE, "input")] {
                let default_id = get_default_endpoint_id(enum_ptr, flow);
                let mut col: *mut c_void = std::ptr::null_mut();
                if enum_endpoints(enum_ptr, flow, DEVICE_STATE_ACTIVE, &mut col) < 0
                    || col.is_null()
                {
                    continue;
                }
                let cvt = com_vtable(col);
                let get_count: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                    std::mem::transmute(*cvt.add(3));
                let item_fn: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*cvt.add(4));

                let mut count: u32 = 0;
                if get_count(col, &mut count) >= 0 {
                    for i in 0..count.min(32) {
                        let mut dev: *mut c_void = std::ptr::null_mut();
                        if item_fn(col, i, &mut dev) >= 0 && !dev.is_null() {
                            if let Some(id) = get_device_id(dev) {
                                let name = get_device_friendly_name(dev)
                                    .unwrap_or_else(|| format!("音频设备 #{i}"));
                                let is_default = default_id.as_ref().is_some_and(|d| d == &id);
                                results.push(AudioSourceInfo {
                                    id,
                                    name,
                                    direction: dir_label.to_string(),
                                    is_default,
                                });
                            }
                            release(dev);
                        }
                    }
                }
                release(col);
            }

            release(enum_ptr);
            results.sort_by(|a, b| {
                a.direction
                    .cmp(&b.direction)
                    .reverse() // "output" before "input"
                    .then_with(|| b.is_default.cmp(&a.is_default))
                    .then_with(|| a.name.cmp(&b.name))
            });
            results
        }
    }

    pub fn sample_audio_source_peak(device_id: Option<&str>) -> Option<f32> {
        unsafe {
            let enum_ptr = create_enumerator()?;
            let vt = com_vtable(enum_ptr);
            let get_def: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vt.add(4));
            let get_dev: extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vt.add(5));

            let mut dev: *mut c_void = std::ptr::null_mut();
            if let Some(id_str) = device_id.filter(|s| !s.trim().is_empty()) {
                let wid: Vec<u16> = id_str.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = get_dev(enum_ptr, wid.as_ptr(), &mut dev);
            }
            if dev.is_null() {
                let _ = get_def(enum_ptr, E_RENDER, E_CONSOLE, &mut dev);
            }
            if dev.is_null() {
                release(enum_ptr);
                return None;
            }

            let dvt = com_vtable(dev);
            let activate: extern "system" fn(
                *mut c_void,
                *const Guid,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*dvt.add(3));

            let mut meter: *mut c_void = std::ptr::null_mut();
            let peak = if activate(
                dev,
                &IID_IAUDIO_METER_INFORMATION,
                CLSCTX_ALL,
                std::ptr::null_mut(),
                &mut meter,
            ) >= 0
                && !meter.is_null()
            {
                let mvt = com_vtable(meter);
                let get_peak: extern "system" fn(*mut c_void, *mut f32) -> i32 =
                    std::mem::transmute(*mvt.add(3));
                let mut val = 0.0f32;
                let res = if get_peak(meter, &mut val) >= 0 {
                    Some(val.clamp(0.0, 1.0))
                } else {
                    None
                };
                release(meter);
                res
            } else {
                None
            };

            release(dev);
            release(enum_ptr);
            peak
        }
    }
}

pub fn list_system_audio_sources() -> Vec<AudioSourceInfo> {
    #[cfg(windows)]
    {
        win_audio::list_system_audio_sources()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub fn sample_audio_source_peak(device_id: Option<&str>) -> Option<f32> {
    #[cfg(windows)]
    {
        win_audio::sample_audio_source_peak(device_id)
    }
    #[cfg(not(windows))]
    {
        let _ = device_id;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactive_rgb_interpolates_and_respects_bounds() {
        let silent = compute_reactive_rgb([0x10, 0x20, 0x30], [0xFF, 0x00, 0x80], 0.0, 100, 100);
        // At silence: 0.22 * [0x10, 0x20, 0x30]
        assert!(silent[0] < 10 && silent[1] < 15);

        let loud = compute_reactive_rgb([0x10, 0x20, 0x30], [0xFF, 0x80, 0x40], 1.0, 100, 100);
        assert_eq!(loud, [0xFF, 0x80, 0x40]);

        let half = compute_reactive_rgb([0, 0, 0], [200, 100, 50], 1.0, 100, 50);
        assert_eq!(half, [100, 50, 25]);
    }

    #[test]
    #[ignore = "Read-only live Windows CoreAudio endpoint enumeration"]
    fn live_readonly_list_audio_sources() {
        let sources = list_system_audio_sources();
        println!("Live CoreAudio sources ({}): {sources:#?}", sources.len());
        assert!(!sources.is_empty(), "Expected at least one active audio endpoint");
        let peak = sample_audio_source_peak(None);
        println!("Default render endpoint peak: {peak:?}");
        assert!(peak.is_some());
    }
}
