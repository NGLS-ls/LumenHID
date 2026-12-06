use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskbarStripState {
    pub category: String,
    pub percent: Option<u8>,
    pub charging: bool,
    pub visible: bool,
}

impl Default for TaskbarStripState {
    fn default() -> Self {
        Self {
            category: "mouse".to_string(),
            percent: None,
            charging: false,
            visible: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripVisualMode {
    /// Battery strictly below 5% and not charging -> crimson alert pill atmosphere
    LowAlertRedPill,
    /// Charging -> transparent taskbar background + animated Option E emerald mini battery
    ChargingTransparent,
    /// Normal (>= 5% or unknown) -> completely transparent taskbar background (adaptive ink)
    TransparentNative,
}

pub fn resolve_strip_visual_mode(percent: Option<u8>, charging: bool) -> StripVisualMode {
    if charging {
        StripVisualMode::ChargingTransparent
    } else if matches!(percent, Some(p) if p < 5) {
        StripVisualMode::LowAlertRedPill
    } else {
        StripVisualMode::TransparentNative
    }
}

pub type StripLeftClickCb = Box<dyn Fn(i32) + Send + Sync>;
pub type StripMenuActionCb = Box<dyn Fn(&str) + Send + Sync>;

static TARGET_STATE: OnceLock<Mutex<TaskbarStripState>> = OnceLock::new();
static LEFT_CLICK_CB: OnceLock<Mutex<Option<StripLeftClickCb>>> = OnceLock::new();
static MENU_ACTION_CB: OnceLock<Mutex<Option<StripMenuActionCb>>> = OnceLock::new();

fn target_state_lock() -> &'static Mutex<TaskbarStripState> {
    TARGET_STATE.get_or_init(|| Mutex::new(TaskbarStripState::default()))
}

fn left_click_cb_lock() -> &'static Mutex<Option<StripLeftClickCb>> {
    LEFT_CLICK_CB.get_or_init(|| Mutex::new(None))
}

fn menu_action_cb_lock() -> &'static Mutex<Option<StripMenuActionCb>> {
    MENU_ACTION_CB.get_or_init(|| Mutex::new(None))
}

pub fn set_callbacks<F1, F2>(on_left_click: F1, on_menu_action: F2)
where
    F1: Fn(i32) + Send + Sync + 'static,
    F2: Fn(&str) + Send + Sync + 'static,
{
    if let Ok(mut g) = left_click_cb_lock().lock() {
        *g = Some(Box::new(on_left_click));
    }
    if let Ok(mut g) = menu_action_cb_lock().lock() {
        *g = Some(Box::new(on_menu_action));
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        left_click_cb_lock, menu_action_cb_lock, resolve_strip_visual_mode, target_state_lock,
        StripVisualMode, TaskbarStripState,
    };
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, Once, OnceLock};

    const WM_DESTROY: u32 = 0x0002;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const WM_TIMER: u32 = 0x0113;
    const WM_QUIT: u32 = 0x0012;
    const WM_APP_UPDATE: u32 = 0x8000 + 1;

    const WS_CHILD: u32 = 0x4000_0000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const GWL_STYLE: i32 = -16;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SW_HIDE: i32 = 0;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_ALPHA: u8 = 0x01;
    const IDC_ARROW: usize = 32512;
    const TME_LEAVE: u32 = 0x0000_0002;
    const TPM_RIGHTALIGN: u32 = 0x0008;
    const TPM_BOTTOMALIGN: u32 = 0x0020;
    const TPM_RETURNCMD: u32 = 0x0100;
    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const HKEY_CURRENT_USER: isize = -0x7FFF_FFFF_isize; // 0x80000001
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    // GDI+ constants verified against Windows SDK (10.0.26100.0)
    const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B_u32 as i32;
    const UNIT_PIXEL: i32 = 2;
    const SMOOTHING_MODE_ANTI_ALIAS: i32 = 4;
    const TEXT_RENDERING_ANTI_ALIAS_GRID_FIT: i32 = 3;
    const LINE_CAP_ROUND: i32 = 2;
    const LINE_JOIN_ROUND: i32 = 2;
    const FONT_STYLE_REGULAR: i32 = 0;
    const FONT_STYLE_BOLD: i32 = 1;
    const STRING_ALIGNMENT_CENTER: i32 = 1;

    static STRIP_HWND: AtomicIsize = AtomicIsize::new(0);
    static THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static THREAD_STARTED: AtomicBool = AtomicBool::new(false);
    static GDIP_INIT: Once = Once::new();
    static GDIP_OK: AtomicBool = AtomicBool::new(false);

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Size {
        cx: i32,
        cy: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BlendFunction {
        blend_op: u8,
        blend_flags: u8,
        source_constant_alpha: u8,
        alpha_format: u8,
    }

    #[repr(C)]
    struct TrackMouseEventStruct {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: isize,
        dw_hover_time: u32,
    }

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: isize,
        suppress_background_thread: i32,
        suppress_external_codecs: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RectF {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            hwnd_parent: isize,
            h_menu: isize,
            h_instance: isize,
            lp_param: isize,
        ) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn IsWindow(hwnd: isize) -> i32;
        fn GetParent(hwnd: isize) -> isize;
        fn SetParent(hwnd_child: isize, hwnd_new_parent: isize) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, n_index: i32, dw_new_long: isize) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn FindWindowExW(
            hwnd_parent: isize,
            hwnd_child_after: isize,
            lpsz_class: *const u16,
            lpsz_window: *const u16,
        ) -> isize;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn LoadCursorW(h_instance: isize, lp_cursor_name: usize) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn SetTimer(hwnd: isize, n_id_event: usize, u_elapse: u32, lp_timer_func: usize) -> usize;
        fn GetMessageW(lp_msg: *mut Msg, hwnd: isize, w_msg_filter_min: u32, w_msg_filter_max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostThreadMessageW(id_thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn UpdateLayeredWindow(
            hwnd: isize,
            hdc_dst: isize,
            ppt_dst: *const Point,
            psize: *const Size,
            hdc_src: isize,
            ppt_src: *const Point,
            cr_key: u32,
            pblend: *const BlendFunction,
            dw_flags: u32,
        ) -> i32;
        fn TrackMouseEvent(lp_event_track: *mut TrackMouseEventStruct) -> i32;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(h_menu: isize, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
        fn TrackPopupMenuEx(
            h_menu: isize,
            u_flags: u32,
            x: i32,
            y: i32,
            hwnd: isize,
            lptpm: isize,
        ) -> i32;
        fn DestroyMenu(h_menu: isize) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateDIBSection(
            hdc: isize,
            pbmi: *const BitmapInfoHeader,
            usage: u32,
            ppv_bits: *mut *mut u8,
            h_section: isize,
            offset: u32,
        ) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
        fn GetCurrentThreadId() -> u32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    #[link(name = "gdiplus")]
    extern "system" {
        fn GdiplusStartup(
            token: *mut usize,
            input: *const GdiplusStartupInput,
            output: *mut c_void,
        ) -> i32;
        fn GdipCreateBitmapFromScan0(
            width: i32,
            height: i32,
            stride: i32,
            format: i32,
            scan0: *mut u8,
            bitmap: *mut *mut c_void,
        ) -> i32;
        fn GdipGetImageGraphicsContext(
            image: *mut c_void,
            graphics: *mut *mut c_void,
        ) -> i32;
        fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
        fn GdipDisposeImage(image: *mut c_void) -> i32;
        fn GdipSetSmoothingMode(graphics: *mut c_void, smoothing_mode: i32) -> i32;
        fn GdipSetTextRenderingHint(graphics: *mut c_void, mode: i32) -> i32;
        fn GdipGraphicsClear(graphics: *mut c_void, color: u32) -> i32;
        fn GdipCreateSolidFill(color: u32, brush: *mut *mut c_void) -> i32;
        fn GdipDeleteBrush(brush: *mut c_void) -> i32;
        fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut *mut c_void) -> i32;
        fn GdipDeletePen(pen: *mut c_void) -> i32;
        fn GdipSetPenStartCap(pen: *mut c_void, cap: i32) -> i32;
        fn GdipSetPenEndCap(pen: *mut c_void, cap: i32) -> i32;
        fn GdipSetPenLineJoin(pen: *mut c_void, join: i32) -> i32;
        fn GdipCreatePath(brush_mode: i32, path: *mut *mut c_void) -> i32;
        fn GdipDeletePath(path: *mut c_void) -> i32;
        fn GdipAddPathArc(
            path: *mut c_void,
            x: f32,
            y: f32,
            width: f32,
            height: f32,
            start_angle: f32,
            sweep_angle: f32,
        ) -> i32;
        fn GdipClosePathFigure(path: *mut c_void) -> i32;
        fn GdipFillPath(graphics: *mut c_void, brush: *mut c_void, path: *mut c_void) -> i32;
        fn GdipDrawPath(graphics: *mut c_void, pen: *mut c_void, path: *mut c_void) -> i32;
        fn GdipDrawLine(
            graphics: *mut c_void,
            pen: *mut c_void,
            x1: f32,
            y1: f32,
            x2: f32,
            y2: f32,
        ) -> i32;
        fn GdipDrawArc(
            graphics: *mut c_void,
            pen: *mut c_void,
            x: f32,
            y: f32,
            width: f32,
            height: f32,
            start_angle: f32,
            sweep_angle: f32,
        ) -> i32;
        fn GdipDrawRectangle(
            graphics: *mut c_void,
            pen: *mut c_void,
            x: f32,
            y: f32,
            width: f32,
            height: f32,
        ) -> i32;
        fn GdipFillRectangle(
            graphics: *mut c_void,
            brush: *mut c_void,
            x: f32,
            y: f32,
            width: f32,
            height: f32,
        ) -> i32;
        fn GdipCreateFontFamilyFromName(
            name: *const u16,
            font_collection: *mut c_void,
            font_family: *mut *mut c_void,
        ) -> i32;
        fn GdipDeleteFontFamily(font_family: *mut c_void) -> i32;
        fn GdipCreateFont(
            font_family: *mut c_void,
            em_size: f32,
            style: i32,
            unit: i32,
            font: *mut *mut c_void,
        ) -> i32;
        fn GdipDeleteFont(font: *mut c_void) -> i32;
        fn GdipCreateStringFormat(
            format_attributes: i32,
            language: u16,
            format: *mut *mut c_void,
        ) -> i32;
        fn GdipDeleteStringFormat(format: *mut c_void) -> i32;
        fn GdipSetStringFormatAlign(format: *mut c_void, align: i32) -> i32;
        fn GdipSetStringFormatLineAlign(format: *mut c_void, align: i32) -> i32;
        fn GdipMeasureString(
            graphics: *mut c_void,
            string: *const u16,
            length: i32,
            font: *mut c_void,
            layout_rect: *const RectF,
            string_format: *mut c_void,
            bounding_box: *mut RectF,
            codepoints_fitted: *mut i32,
            lines_filled: *mut i32,
        ) -> i32;
        fn GdipDrawString(
            graphics: *mut c_void,
            string: *const u16,
            length: i32,
            font: *mut c_void,
            layout_rect: *const RectF,
            string_format: *mut c_void,
            brush: *mut c_void,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn ensure_gdiplus() -> bool {
        GDIP_INIT.call_once(|| {
            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: 0,
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let status = unsafe { GdiplusStartup(&mut token, &input, ptr::null_mut()) };
            GDIP_OK.store(status == 0, Ordering::Release);
        });
        GDIP_OK.load(Ordering::Acquire)
    }

    fn is_light_taskbar() -> bool {
        let sub = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let val = to_wide("SystemUsesLightTheme");
        let mut data: u32 = 0;
        let mut size: u32 = 4;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                val.as_ptr(),
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                (&mut data as *mut u32).cast::<c_void>(),
                &mut size,
            )
        };
        status == 0 && data == 1
    }

    unsafe fn add_rounded_rect_path(path: *mut c_void, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let r = r.min(w * 0.5).min(h * 0.5).max(0.5);
        let d = r * 2.0;
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }

    unsafe fn draw_charging_mini_battery(
        g: *mut c_void,
        x: f32,
        cy: f32,
        s: f32,
        color: u32,
        phase: u8,
    ) {
        let bw = 8.0 * s;
        let bh = 12.5 * s;
        let bx = x;
        let by = cy - bh * 0.5 + 0.5 * s;

        let mut pen: *mut c_void = ptr::null_mut();
        GdipCreatePen1(color, 1.35 * s, UNIT_PIXEL, &mut pen);
        GdipSetPenStartCap(pen, LINE_CAP_ROUND);
        GdipSetPenEndCap(pen, LINE_CAP_ROUND);
        GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);

        let mut path: *mut c_void = ptr::null_mut();
        GdipCreatePath(0, &mut path);
        add_rounded_rect_path(path, bx, by, bw, bh, 2.0 * s);
        GdipDrawPath(g, pen, path);
        GdipDeletePath(path);

        // Battery top nub
        GdipDrawLine(g, pen, bx + bw * 0.3, by - 1.4 * s, bx + bw * 0.7, by - 1.4 * s);
        GdipDeletePen(pen);

        // Option E 3-bar bottom-to-top animated levels
        let bar_w = bw - 3.6 * s;
        let bar_h = 1.9 * s;
        let bar_x = bx + 1.8 * s;
        let lit_color = color;
        let dim_color = (color & 0x00FF_FFFF) | 0x4500_0000;

        let mut lit_brush: *mut c_void = ptr::null_mut();
        let mut dim_brush: *mut c_void = ptr::null_mut();
        GdipCreateSolidFill(lit_color, &mut lit_brush);
        GdipCreateSolidFill(dim_color, &mut dim_brush);

        // phase cycles: 0 -> bottom bar, 1 -> bottom 2 bars, 2 -> all 3 bars, 3 -> all 3 bars
        let bar_ys = [
            by + bh - 3.4 * s,
            by + bh - 6.1 * s,
            by + bh - 8.8 * s,
        ];
        let active_count = match phase % 4 {
            0 => 1,
            1 => 2,
            _ => 3,
        };
        for (idx, &by_pos) in bar_ys.iter().enumerate() {
            let brush = if idx < active_count { lit_brush } else { dim_brush };
            GdipFillRectangle(g, brush, bar_x, by_pos, bar_w, bar_h);
        }

        GdipDeleteBrush(lit_brush);
        GdipDeleteBrush(dim_brush);
    }

    unsafe fn draw_device_icon(g: *mut c_void, category: &str, x: f32, cy: f32, s: f32, color: u32) {
        let mut pen: *mut c_void = ptr::null_mut();
        GdipCreatePen1(color, 1.45 * s, UNIT_PIXEL, &mut pen);
        GdipSetPenStartCap(pen, LINE_CAP_ROUND);
        GdipSetPenEndCap(pen, LINE_CAP_ROUND);
        GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);

        match category {
            "keyboard" => {
                let w = 15.0 * s;
                let h = 10.5 * s;
                let top = cy - h * 0.5;
                let mut path: *mut c_void = ptr::null_mut();
                GdipCreatePath(0, &mut path);
                add_rounded_rect_path(path, x, top, w, h, 2.2 * s);
                GdipDrawPath(g, pen, path);
                GdipDeletePath(path);

                let mut brush: *mut c_void = ptr::null_mut();
                GdipCreateSolidFill(color, &mut brush);
                for kx in [3.2, 6.6, 10.0] {
                    GdipFillRectangle(g, brush, x + kx * s, top + 3.0 * s, 1.5 * s, 1.5 * s);
                }
                GdipDeleteBrush(brush);
                GdipDrawLine(g, pen, x + 4.2 * s, top + 7.4 * s, x + w - 4.2 * s, top + 7.4 * s);
            }
            "headset" => {
                let w = 13.5 * s;
                let top = cy - 6.8 * s;
                // Headband arc
                GdipDrawArc(g, pen, x + 0.6 * s, top, w - 1.2 * s, 11.0 * s, 180.0, 180.0);
                // Side stems down to earcups
                GdipDrawLine(g, pen, x + 0.6 * s, top + 5.5 * s, x + 0.6 * s, top + 11.2 * s);
                GdipDrawLine(
                    g,
                    pen,
                    x + w - 0.6 * s,
                    top + 5.5 * s,
                    x + w - 0.6 * s,
                    top + 11.2 * s,
                );
                // Earcup pills
                GdipDrawRectangle(g, pen, x + 0.6 * s, top + 8.0 * s, 2.8 * s, 5.2 * s);
                GdipDrawRectangle(g, pen, x + w - 3.4 * s, top + 8.0 * s, 2.8 * s, 5.2 * s);
            }
            _ => {
                // Mouse icon matching the user's crisp reference screenshot
                let w = 10.0 * s;
                let h = 14.5 * s;
                let ix = x + 1.5 * s;
                let top = cy - h * 0.5;
                let mut path: *mut c_void = ptr::null_mut();
                GdipCreatePath(0, &mut path);
                add_rounded_rect_path(path, ix, top, w, h, w * 0.5);
                GdipDrawPath(g, pen, path);
                GdipDeletePath(path);

                // Vertical wheel tick inside upper half of mouse
                GdipDrawLine(g, pen, ix + w * 0.5, top + 3.0 * s, ix + w * 0.5, top + 6.4 * s);
            }
        }

        GdipDeletePen(pen);
    }

    pub fn render_strip_bitmap_rgba(
        state: &TaskbarStripState,
        taskbar_height: i32,
        scale: f64,
        light_taskbar: bool,
        hovered: bool,
        anim_phase: u8,
    ) -> Option<(i32, i32, Vec<u8>)> {
        if !ensure_gdiplus() {
            return None;
        }
        let s = (scale as f32).clamp(0.75, 4.0);
        let h = taskbar_height.max((28.0 * s).round() as i32);
        let mode = resolve_strip_visual_mode(state.percent, state.charging);

        let text = match state.percent {
            Some(p) => format!("{p}%"),
            None => "--".to_string(),
        };
        let text_w = to_wide(&text);
        let font_name_primary = to_wide("Segoe UI Variable Text");
        let font_name_fallback = to_wide("Segoe UI");

        unsafe {
            // 1) Measure string width first using a tiny 1x1 scratch PARGB bitmap
            let mut tmp_pixels = [0u8; 4];
            let mut tmp_bmp: *mut c_void = ptr::null_mut();
            let mut tmp_g: *mut c_void = ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                1,
                1,
                4,
                PIXEL_FORMAT_32BPP_PARGB,
                tmp_pixels.as_mut_ptr(),
                &mut tmp_bmp,
            ) != 0
                || tmp_bmp.is_null()
            {
                return None;
            }
            if GdipGetImageGraphicsContext(tmp_bmp, &mut tmp_g) != 0 || tmp_g.is_null() {
                GdipDisposeImage(tmp_bmp);
                return None;
            }

            let mut family: *mut c_void = ptr::null_mut();
            let _ = GdipCreateFontFamilyFromName(
                font_name_primary.as_ptr(),
                ptr::null_mut(),
                &mut family,
            );
            if family.is_null() {
                let _ = GdipCreateFontFamilyFromName(
                    font_name_fallback.as_ptr(),
                    ptr::null_mut(),
                    &mut family,
                );
            }
            if family.is_null() {
                GdipDeleteGraphics(tmp_g);
                GdipDisposeImage(tmp_bmp);
                return None;
            }

            let font_size = 13.0 * s;
            let font_style = if mode == StripVisualMode::LowAlertRedPill {
                FONT_STYLE_BOLD
            } else {
                FONT_STYLE_REGULAR
            };
            let mut font: *mut c_void = ptr::null_mut();
            GdipCreateFont(family, font_size, font_style, UNIT_PIXEL, &mut font);

            let mut fmt: *mut c_void = ptr::null_mut();
            GdipCreateStringFormat(0, 0, &mut fmt);
            GdipSetStringFormatAlign(fmt, STRING_ALIGNMENT_CENTER);
            GdipSetStringFormatLineAlign(fmt, STRING_ALIGNMENT_CENTER);

            let measure_rect = RectF {
                x: 0.0,
                y: 0.0,
                width: 240.0 * s,
                height: h as f32,
            };
            let mut bounds = RectF {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            };
            GdipMeasureString(
                tmp_g,
                text_w.as_ptr(),
                -1,
                font,
                &measure_rect,
                fmt,
                &mut bounds,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            GdipDeleteGraphics(tmp_g);
            GdipDisposeImage(tmp_bmp);

            let pad_x = match mode {
                StripVisualMode::LowAlertRedPill => 10.0 * s,
                _ => 8.0 * s,
            };
            let bolt_w = if mode == StripVisualMode::ChargingTransparent {
                8.0 * s + 4.5 * s
            } else {
                0.0
            };
            let dev_w = match state.category.as_str() {
                "keyboard" => 15.0 * s,
                "headset" => 13.5 * s,
                _ => 12.5 * s,
            };
            let gap = 5.0 * s;
            let text_box_w = bounds.width.max(24.0 * s) + 4.0 * s;
            let total_w = (pad_x * 2.0 + bolt_w + dev_w + gap + text_box_w).ceil() as i32;
            let w = total_w.max((48.0 * s).round() as i32);

            // 2) Render onto real w * h premultiplied ARGB pixel buffer
            let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
            let mut bmp: *mut c_void = ptr::null_mut();
            let mut g: *mut c_void = ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                w,
                h,
                w * 4,
                PIXEL_FORMAT_32BPP_PARGB,
                pixels.as_mut_ptr(),
                &mut bmp,
            ) != 0
                || bmp.is_null()
            {
                GdipDeleteStringFormat(fmt);
                GdipDeleteFont(font);
                GdipDeleteFontFamily(family);
                return None;
            }
            if GdipGetImageGraphicsContext(bmp, &mut g) != 0 || g.is_null() {
                GdipDisposeImage(bmp);
                GdipDeleteStringFormat(fmt);
                GdipDeleteFont(font);
                GdipDeleteFontFamily(family);
                return None;
            }

            GdipSetSmoothingMode(g, SMOOTHING_MODE_ANTI_ALIAS);
            GdipSetTextRenderingHint(g, TEXT_RENDERING_ANTI_ALIAS_GRID_FIT);

            // Alpha = 1 invisible floor guarantees mouse hit-testing works across transparent background
            GdipGraphicsClear(g, 0x0100_0000);

            let cy = (h as f32) * 0.5;
            match mode {
                StripVisualMode::LowAlertRedPill => {
                    let pill_h = (28.0 * s).min(h as f32 - 6.0 * s);
                    let pill_y = cy - pill_h * 0.5;
                    let pill_w = (w as f32) - 2.0 * s;
                    let mut bg_brush: *mut c_void = ptr::null_mut();
                    let mut rim_pen: *mut c_void = ptr::null_mut();
                    let mut path: *mut c_void = ptr::null_mut();
                    GdipCreateSolidFill(0xF4BE_123C, &mut bg_brush);
                    GdipCreatePen1(0x52FF_FFFF, 1.0 * s, UNIT_PIXEL, &mut rim_pen);
                    GdipCreatePath(0, &mut path);
                    add_rounded_rect_path(path, 1.0 * s, pill_y, pill_w, pill_h, pill_h * 0.5);
                    GdipFillPath(g, bg_brush, path);
                    GdipDrawPath(g, rim_pen, path);
                    GdipDeletePath(path);
                    GdipDeletePen(rim_pen);
                    GdipDeleteBrush(bg_brush);
                }
                _ if hovered => {
                    let hov_h = (h as f32) - 8.0 * s;
                    let hov_y = cy - hov_h * 0.5;
                    let hov_color = if light_taskbar { 0x1200_0000 } else { 0x1EFF_FFFF };
                    let mut hov_brush: *mut c_void = ptr::null_mut();
                    let mut path: *mut c_void = ptr::null_mut();
                    GdipCreateSolidFill(hov_color, &mut hov_brush);
                    GdipCreatePath(0, &mut path);
                    add_rounded_rect_path(
                        path,
                        1.0 * s,
                        hov_y,
                        (w as f32) - 2.0 * s,
                        hov_h,
                        5.0 * s,
                    );
                    GdipFillPath(g, hov_brush, path);
                    GdipDeletePath(path);
                    GdipDeleteBrush(hov_brush);
                }
                _ => {}
            }

            let fg_color: u32 = match mode {
                StripVisualMode::LowAlertRedPill => 0xFFFF_FFFF,
                _ if light_taskbar => 0xFF1A_1A1A,
                _ => 0xFFFF_FFFF,
            };
            let charge_color: u32 = if light_taskbar { 0xFF10_9642 } else { 0xFF4A_DE80 };

            let mut cursor_x = pad_x;
            if mode == StripVisualMode::ChargingTransparent {
                draw_charging_mini_battery(g, cursor_x, cy, s, charge_color, anim_phase);
                cursor_x += bolt_w;
            }
            draw_device_icon(g, &state.category, cursor_x, cy, s, fg_color);
            cursor_x += dev_w + gap;

            let mut text_brush: *mut c_void = ptr::null_mut();
            GdipCreateSolidFill(fg_color, &mut text_brush);
            let draw_rect = RectF {
                x: cursor_x - 2.0 * s,
                y: 0.5 * s,
                width: text_box_w,
                height: h as f32,
            };
            GdipDrawString(
                g,
                text_w.as_ptr(),
                -1,
                font,
                &draw_rect,
                fmt,
                text_brush,
            );

            GdipDeleteBrush(text_brush);
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
            GdipDeleteFontFamily(family);
            GdipDeleteGraphics(g);
            GdipDisposeImage(bmp);

            Some((w, h, pixels))
        }
    }

    struct StripWindowRuntime {
        hwnd: isize,
        tray_hwnd: isize,
        notify_hwnd: isize,
        hovered: bool,
        anim_phase: u8,
        timer_ms: u32,
        last_key: String,
    }

    impl StripWindowRuntime {
        fn new() -> Self {
            Self {
                hwnd: 0,
                tray_hwnd: 0,
                notify_hwnd: 0,
                hovered: false,
                anim_phase: 0,
                timer_ms: 1000,
                last_key: String::new(),
            }
        }
    }

    static RUNTIME: OnceLock<Mutex<StripWindowRuntime>> = OnceLock::new();

    fn runtime_lock() -> &'static Mutex<StripWindowRuntime> {
        RUNTIME.get_or_init(|| Mutex::new(StripWindowRuntime::new()))
    }

    unsafe fn get_rect(hwnd: isize) -> Rect {
        let mut r = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetWindowRect(hwnd, &mut r);
        r
    }

    unsafe fn create_strip_child(rt: &mut StripWindowRuntime) -> bool {
        let tray_cls = to_wide("Shell_TrayWnd");
        let notify_cls = to_wide("TrayNotifyWnd");
        let tray = FindWindowW(tray_cls.as_ptr(), ptr::null());
        if tray == 0 {
            return false;
        }
        let notify = FindWindowExW(tray, 0, notify_cls.as_ptr(), ptr::null());
        if notify == 0 {
            return false;
        }
        let tr = get_rect(tray);
        if (tr.right - tr.left) < (tr.bottom - tr.top) {
            return false;
        }

        let cls_name = to_wide("LumenHidTaskbarStrip");
        let title = to_wide("LumenHIDBatteryStrip");
        let hinst = GetModuleHandleW(ptr::null());
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            0,
            0,
            hinst,
            0,
        );
        if hwnd == 0 {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_CHILD as isize);
        if SetParent(hwnd, tray) == 0 {
            DestroyWindow(hwnd);
            return false;
        }

        rt.hwnd = hwnd;
        rt.tray_hwnd = tray;
        rt.notify_hwnd = notify;
        rt.last_key.clear();
        STRIP_HWND.store(hwnd, Ordering::Release);
        true
    }

    unsafe fn blit_rgba_layered(hwnd: isize, w: i32, h: i32, bgra: &[u8]) {
        let screen_dc = GetDC(0);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: w,
            bi_height: -h, // top-down DIB matching GDI+ scanlines
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: 0,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        };
        let mut bits: *mut u8 = ptr::null_mut();
        let bmp = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, 0, 0);
        if bmp != 0 && !bits.is_null() {
            ptr::copy_nonoverlapping(bgra.as_ptr(), bits, bgra.len());
            let old = SelectObject(mem_dc, bmp);
            let sz = Size { cx: w, cy: h };
            let src_pt = Point { x: 0, y: 0 };
            let blend = BlendFunction {
                blend_op: 0,
                blend_flags: 0,
                source_constant_alpha: 255,
                alpha_format: AC_SRC_ALPHA,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                ptr::null(),
                &sz,
                mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
        }
        if bmp != 0 {
            DeleteObject(bmp);
        }
        DeleteDC(mem_dc);
        ReleaseDC(0, screen_dc);
    }

    unsafe fn update_strip_now(rt: &mut StripWindowRuntime) {
        let state = target_state_lock()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        if !state.visible {
            if rt.hwnd != 0 {
                ShowWindow(rt.hwnd, SW_HIDE);
            }
            rt.last_key.clear();
            return;
        }

        if rt.hwnd == 0 || IsWindow(rt.hwnd) == 0 {
            rt.hwnd = 0;
            STRIP_HWND.store(0, Ordering::Release);
            if !create_strip_child(rt) {
                return;
            }
        } else if IsWindow(rt.tray_hwnd) == 0 || GetParent(rt.hwnd) != rt.tray_hwnd {
            DestroyWindow(rt.hwnd);
            rt.hwnd = 0;
            STRIP_HWND.store(0, Ordering::Release);
            if !create_strip_child(rt) {
                return;
            }
        }

        // Adapt timer cadence: 450ms when charging for 3-bar Option E animation, 1000ms idle
        let desired_timer = if state.charging { 450 } else { 1000 };
        if rt.timer_ms != desired_timer {
            rt.timer_ms = desired_timer;
            SetTimer(0, 0, desired_timer, 0);
        }

        let tr = get_rect(rt.tray_hwnd);
        let nr = get_rect(rt.notify_hwnd);
        let tb_h = (tr.bottom - tr.top).max(24);
        let dpi = GetDpiForWindow(rt.tray_hwnd);
        let scale = if dpi > 0 { dpi as f64 / 96.0 } else { 1.0 };
        let light = is_light_taskbar();
        let phase = if state.charging { rt.anim_phase } else { 0 };

        let key = format!(
            "{}:{:?}:{}:{}:{}:{}:{}:{}:{}:{}",
            state.category,
            state.percent,
            state.charging,
            tb_h,
            (scale * 100.0).round() as i32,
            light,
            rt.hovered,
            phase,
            tr.left,
            nr.left
        );
        if key == rt.last_key {
            return;
        }
        rt.last_key = key;

        if let Some((w, h, pixels)) =
            render_strip_bitmap_rgba(&state, tb_h, scale, light, rt.hovered, phase)
        {
            let gap_px = (8.0 * scale).round() as i32;
            let x = (nr.left - tr.left - w - gap_px).max(4);
            SetWindowPos(rt.hwnd, 0, x, 0, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            blit_rgba_layered(rt.hwnd, w, h, &pixels);
        }
    }

    unsafe fn show_context_menu(hwnd: isize) {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let open_txt = to_wide("打开 LumenHID 主界面");
        let refresh_txt = to_wide("立即刷新外设电量");
        let mode_txt = to_wide("切换为系统托盘数字徽章");
        let exit_txt = to_wide("完全退出 LumenHID");

        AppendMenuW(menu, MF_STRING, 1001, open_txt.as_ptr());
        AppendMenuW(menu, MF_STRING, 1002, refresh_txt.as_ptr());
        AppendMenuW(menu, MF_STRING, 1003, mode_txt.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MF_STRING, 1004, exit_txt.as_ptr());

        let mut pt = Point { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            hwnd,
            0,
        );
        DestroyMenu(menu);

        let action = match cmd {
            1001 => Some("open_main"),
            1002 => Some("refresh"),
            1003 => Some("switch_to_tray"),
            1004 => Some("exit"),
            _ => None,
        };
        if let Some(act) = action {
            if let Ok(guard) = menu_action_cb_lock().lock() {
                if let Some(cb) = guard.as_ref() {
                    cb(act);
                }
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        match msg {
            WM_APP_UPDATE => {
                if let Ok(mut rt) = runtime_lock().lock() {
                    update_strip_now(&mut rt);
                }
                0
            }
            WM_MOUSEMOVE => {
                let mut changed = false;
                if let Ok(mut rt) = runtime_lock().lock() {
                    if !rt.hovered {
                        rt.hovered = true;
                        changed = true;
                    }
                    if changed {
                        update_strip_now(&mut rt);
                    }
                }
                if changed {
                    let mut tme = TrackMouseEventStruct {
                        cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        dw_flags: TME_LEAVE,
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
                0
            }
            WM_MOUSELEAVE => {
                if let Ok(mut rt) = runtime_lock().lock() {
                    if rt.hovered {
                        rt.hovered = false;
                        update_strip_now(&mut rt);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                let rc = get_rect(hwnd);
                let center_x = (rc.left + rc.right) / 2;
                if let Ok(guard) = left_click_cb_lock().lock() {
                    if let Some(cb) = guard.as_ref() {
                        cb(center_x);
                    }
                }
                0
            }
            WM_RBUTTONUP => {
                show_context_menu(hwnd);
                0
            }
            WM_DESTROY => {
                if let Ok(mut rt) = runtime_lock().lock() {
                    if rt.hwnd == hwnd {
                        rt.hwnd = 0;
                        STRIP_HWND.store(0, Ordering::Release);
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn ensure_thread_running() {
        if THREAD_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        std::thread::Builder::new()
            .name("lumen-taskbar-strip".to_string())
            .spawn(|| unsafe {
                let tid = GetCurrentThreadId();
                THREAD_ID.store(tid, Ordering::Release);

                let cls_name = to_wide("LumenHidTaskbarStrip");
                let hinst = GetModuleHandleW(ptr::null());
                let wc = WndClassExW {
                    cb_size: std::mem::size_of::<WndClassExW>() as u32,
                    style: 0,
                    lpfn_wnd_proc: Some(wnd_proc),
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: hinst,
                    h_icon: 0,
                    h_cursor: LoadCursorW(0, IDC_ARROW),
                    hbr_background: 0,
                    lpsz_menu_name: ptr::null(),
                    lpsz_class_name: cls_name.as_ptr(),
                    h_icon_sm: 0,
                };
                RegisterClassExW(&wc);

                if let Ok(mut rt) = runtime_lock().lock() {
                    update_strip_now(&mut rt);
                }

                SetTimer(0, 0, 1000, 0);
                let mut msg = Msg {
                    hwnd: 0,
                    message: 0,
                    wparam: 0,
                    lparam: 0,
                    time: 0,
                    pt: Point { x: 0, y: 0 },
                };
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    if msg.message == WM_TIMER && msg.hwnd == 0 {
                        if let Ok(mut rt) = runtime_lock().lock() {
                            rt.anim_phase = (rt.anim_phase + 1) % 4;
                            update_strip_now(&mut rt);
                        }
                        continue;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                if let Ok(mut rt) = runtime_lock().lock() {
                    if rt.hwnd != 0 {
                        DestroyWindow(rt.hwnd);
                        rt.hwnd = 0;
                        STRIP_HWND.store(0, Ordering::Release);
                    }
                }
                THREAD_ID.store(0, Ordering::Release);
                THREAD_STARTED.store(false, Ordering::Release);
            })
            .ok();
    }

    pub fn start_or_update(state: TaskbarStripState) {
        if let Ok(mut g) = target_state_lock().lock() {
            *g = state;
        }
        ensure_thread_running();
        let hwnd = STRIP_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_UPDATE, 0, 0);
            }
        }
    }

    pub fn hide() {
        if let Ok(mut g) = target_state_lock().lock() {
            g.visible = false;
        }
        let hwnd = STRIP_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_UPDATE, 0, 0);
            }
        }
    }

    pub fn stop() {
        hide();
        let tid = THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn test_render_strip(
        state: &TaskbarStripState,
        taskbar_height: i32,
        scale: f64,
        light_taskbar: bool,
        hovered: bool,
        anim_phase: u8,
    ) -> Option<(i32, i32, Vec<u8>)> {
        render_strip_bitmap_rgba(state, taskbar_height, scale, light_taskbar, hovered, anim_phase)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::TaskbarStripState;

    pub fn start_or_update(_state: TaskbarStripState) {}
    pub fn stop() {}
}

pub fn start_or_update(state: TaskbarStripState) {
    imp::start_or_update(state);
}

pub fn stop() {
    imp::stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_strip_visual_mode_at_5_percent_threshold() {
        assert_eq!(
            resolve_strip_visual_mode(Some(0), false),
            StripVisualMode::LowAlertRedPill
        );
        assert_eq!(
            resolve_strip_visual_mode(Some(4), false),
            StripVisualMode::LowAlertRedPill
        );
        // >= 5% removes background pill completely
        assert_eq!(
            resolve_strip_visual_mode(Some(5), false),
            StripVisualMode::TransparentNative
        );
        assert_eq!(
            resolve_strip_visual_mode(Some(92), false),
            StripVisualMode::TransparentNative
        );
        assert_eq!(
            resolve_strip_visual_mode(None, false),
            StripVisualMode::TransparentNative
        );
        // Charging keeps transparent background with animated green battery even at 3%
        assert_eq!(
            resolve_strip_visual_mode(Some(3), true),
            StripVisualMode::ChargingTransparent
        );
    }

    #[cfg(windows)]
    #[test]
    fn renders_transparent_above_5_percent_and_crimson_pill_below_5_percent() {
        let normal = TaskbarStripState {
            category: "mouse".to_string(),
            percent: Some(92),
            charging: false,
            visible: true,
        };
        let (w_norm, h_norm, px_norm) =
            imp::test_render_strip(&normal, 48, 1.0, true, false, 0).expect("gdi+ render");
        assert!(w_norm >= 55 && h_norm == 48);
        // Top-left padding pixel at (2, 12) must remain transparent hit-floor alpha == 1
        let norm_bg_alpha = px_norm[(12 * (w_norm as usize) + 2) * 4 + 3];
        assert_eq!(norm_bg_alpha, 1);

        let low = TaskbarStripState {
            category: "mouse".to_string(),
            percent: Some(3),
            charging: false,
            visible: true,
        };
        let (w_low, h_low, px_low) =
            imp::test_render_strip(&low, 48, 1.0, true, false, 0).expect("gdi+ render low");
        // Mid-left inside the red pill at (4, h_low/2) must be crimson with high alpha
        let idx = ((h_low as usize / 2) * (w_low as usize) + 4) * 4;
        assert!(px_low[idx + 3] > 200);
        // BGRA byte order: R is idx+2, B is idx+0
        assert!(px_low[idx + 2] > px_low[idx] + 80);

        let chg = TaskbarStripState {
            category: "mouse".to_string(),
            percent: Some(38),
            charging: true,
            visible: true,
        };
        let (w_chg, _h_chg, px_chg) =
            imp::test_render_strip(&chg, 48, 1.0, true, false, 2).expect("gdi+ render chg");
        assert!(w_chg > w_norm);
        let chg_bg_alpha = px_chg[(12 * (w_chg as usize) + 2) * 4 + 3];
        assert_eq!(chg_bg_alpha, 1);
    }
}
