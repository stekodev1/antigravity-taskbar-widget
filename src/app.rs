use crate::config::{Config, config_path, debug_log_path, load_config, save_config};
use crate::usage::{
    MockScenario, SharedUsageState, append_usage_debug_log, fetch_live, format_countdown,
    mock_snapshot, unix_now,
};
use crate::win32_utils::{
    colorref, is_fullscreen_app_active, is_process_running, parse_color, sample_screen_color,
    scale, set_start_with_windows, start_with_windows_enabled, taskbar_rect,
    try_acquire_single_instance, wide,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC,
    DeleteObject, ETO_OPTIONS, EndPaint, ExtTextOutW, FF_SWISS, FW_BOLD, FW_NORMAL, FillRect,
    GetDC, GetTextExtentPoint32W, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::Graphics::GdiPlus::{
    FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath,
    GdipDeletePen, GdipDrawArc, GdipDrawEllipse, GdipDrawLine, GdipDrawPath, GdipFillPath,
    GdipSetPenEndCap, GdipSetPenStartCap, GdipSetSmoothingMode, GdiplusShutdown, GdiplusStartup,
    GdiplusStartupInput, GdiplusStartupOutput, GpBrush, GpGraphics, GpPath, GpPen, LineCapRound,
    Ok as GdiplusOk, SmoothingModeAntiAlias, UnitPixel,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CS_DBLCLKS, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowExW, GWLP_USERDATA, GetClientRect,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect, HCURSOR, HMENU, HWND_TOPMOST,
    IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE, MB_ICONWARNING, MB_OK, MF_CHECKED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    SW_HIDE, SW_SHOWNA, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_RETURNCMD, TrackPopupMenuEx,
    TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_NCCREATE,
    WM_NCDESTROY, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 1000;
const WM_APP_USAGE_UPDATED: u32 = WM_APP + 1;

const MENU_SWITCH: u32 = 1001;
const MENU_REFRESH: u32 = 1002;
const MENU_OFFSET_X_MINUS: u32 = 1010;
const MENU_OFFSET_X_PLUS: u32 = 1011;
const MENU_OFFSET_Y_MINUS: u32 = 1012;
const MENU_OFFSET_Y_PLUS: u32 = 1013;
const MENU_OFFSET_RESET: u32 = 1014;
const MENU_STARTUP: u32 = 1020;
const MENU_OPEN_CONFIG: u32 = 1021;
const MENU_EXIT: u32 = 1099;

pub struct RunOptions {
    pub mock: bool,
    pub mock_scenario: MockScenario,
}

#[derive(Clone, Debug)]
struct MetricModel {
    label: String,
    percent_text: String,
    countdown_text: String,
    fraction: f64,
}

#[derive(Clone, Debug)]
enum DisplayContent {
    Metrics([MetricModel; 2]),
    Status { text: String, error: bool },
}

#[derive(Clone, Debug)]
struct DisplayModel {
    content: DisplayContent,
    loading: bool,
    signature: String,
}

fn normalized_metric_label(text: &str) -> String {
    if text.trim().eq_ignore_ascii_case("5h") {
        "5h".to_string()
    } else if text.trim().eq_ignore_ascii_case("sem") {
        "SEM".to_string()
    } else {
        text.to_string()
    }
}

pub struct App {
    hwnd: HWND,
    config: Config,
    config_path: std::path::PathBuf,
    log_path: std::path::PathBuf,
    shared: Arc<Mutex<SharedUsageState>>,
    fetch_in_flight: Arc<AtomicBool>,
    cancel_fetch: Arc<AtomicBool>,
    suppress_next_left_up: bool,
    mock: bool,
    mock_scenario: MockScenario,
    next_poll_at: Instant,
    last_signature: String,
    last_rect: Option<(i32, i32, i32, i32)>,
    visible: bool,
    fullscreen: bool,
    label_font: HFONT,
    value_font: HFONT,
    font_dpi: u32,
    sampled_taskbar_color: COLORREF,
}

impl App {
    fn new(options: RunOptions) -> Self {
        let config_file = config_path();
        let config = load_config(&config_file);
        Self {
            hwnd: HWND::default(),
            config,
            config_path: config_file,
            log_path: debug_log_path(),
            shared: Arc::new(Mutex::new(SharedUsageState::default())),
            fetch_in_flight: Arc::new(AtomicBool::new(false)),
            cancel_fetch: Arc::new(AtomicBool::new(false)),
            suppress_next_left_up: false,
            mock: options.mock,
            mock_scenario: options.mock_scenario,
            next_poll_at: Instant::now(),
            last_signature: String::new(),
            last_rect: None,
            visible: false,
            fullscreen: false,
            label_font: HFONT::default(),
            value_font: HFONT::default(),
            font_dpi: 0,
            sampled_taskbar_color: colorref(0x1c, 0x1c, 0x1c),
        }
    }

    fn dpi(&self) -> u32 {
        if self.hwnd.0.is_null() {
            96
        } else {
            unsafe { GetDpiForWindow(self.hwnd) }.max(96)
        }
    }

    fn create_font(dpi: u32, points_x10: i32, weight: i32) -> HFONT {
        let height = -(((dpi as i32) * points_x10 + 360) / 720);
        unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                (DEFAULT_PITCH.0 as u32) | (FF_SWISS.0 as u32),
                w!("Segoe UI"),
            )
        }
    }

    fn ensure_font(&mut self) {
        let dpi = self.dpi();
        if !self.label_font.0.is_null() && !self.value_font.0.is_null() && self.font_dpi == dpi {
            return;
        }

        unsafe {
            if !self.label_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.label_font.0));
            }
            if !self.value_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.value_font.0));
            }
        }

        self.label_font = Self::create_font(dpi, 90, FW_BOLD.0 as i32);
        self.value_font = Self::create_font(dpi, 90, FW_NORMAL.0 as i32);
        self.font_dpi = dpi;
    }

    fn build_display_model(&self) -> DisplayModel {
        let state = self
            .shared
            .lock()
            .expect("shared usage state poisoned")
            .clone();
        let loading = state.loading;

        let content = if let Some(snapshot) = state.snapshot.as_ref() {
            let group = snapshot.group(self.config.active_group);
            let now = unix_now();
            let five_percent = (group.five_hour.remaining_fraction * 100.0).round() as i32;
            let weekly_percent = (group.weekly.remaining_fraction * 100.0).round() as i32;
            DisplayContent::Metrics([
                MetricModel {
                    label: normalized_metric_label(&self.config.label_5h),
                    percent_text: format!("{five_percent}%"),
                    countdown_text: format!(
                        "({})",
                        format_countdown(group.five_hour.reset_unix, now)
                    ),
                    fraction: group.five_hour.remaining_fraction,
                },
                MetricModel {
                    label: normalized_metric_label(&self.config.label_weekly),
                    percent_text: format!("{weekly_percent}%"),
                    countdown_text: format!("({})", format_countdown(group.weekly.reset_unix, now)),
                    fraction: group.weekly.remaining_fraction,
                },
            ])
        } else {
            let error = state.error.is_some();
            let text = if loading {
                "AGY …".to_string()
            } else if error {
                "AGY error".to_string()
            } else {
                "AGY --".to_string()
            };
            DisplayContent::Status { text, error }
        };

        DisplayModel {
            signature: format!("{:?}|{}|{:?}", self.config.active_group, loading, content),
            content,
            loading,
        }
    }

    unsafe fn measure_text_width(hdc: HDC, text: &str) -> i32 {
        let wide_text: Vec<u16> = text.encode_utf16().collect();
        if wide_text.is_empty() {
            return 0;
        }
        let mut size = windows::Win32::Foundation::SIZE::default();
        unsafe {
            let _ = GetTextExtentPoint32W(hdc, &wide_text, &mut size);
        }
        size.cx
    }

    unsafe fn measure_text_width_with_font(hdc: HDC, font: HFONT, text: &str) -> i32 {
        if font.0.is_null() {
            return unsafe { Self::measure_text_width(hdc, text) };
        }
        unsafe {
            let old_font = SelectObject(hdc, HGDIOBJ(font.0));
            let width = Self::measure_text_width(hdc, text);
            let _ = SelectObject(hdc, old_font);
            width
        }
    }

    unsafe fn measure_metric_text_width(
        hdc: HDC,
        label_font: HFONT,
        value_font: HFONT,
        metric: &MetricModel,
    ) -> i32 {
        unsafe {
            let label_width = Self::measure_text_width_with_font(hdc, label_font, &metric.label);
            let percent_width =
                Self::measure_text_width_with_font(hdc, value_font, &metric.percent_text);
            let space_width = Self::measure_text_width_with_font(hdc, value_font, " ");
            let countdown_width =
                Self::measure_text_width_with_font(hdc, value_font, &metric.countdown_text);
            label_width.max(percent_width + space_width + countdown_width)
        }
    }

    fn measure_display_width(&mut self, model: &DisplayModel) -> i32 {
        self.ensure_font();
        let dpi = self.dpi();
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            if dc.0.is_null() {
                return scale(205, dpi);
            }

            let padding = scale(9, dpi);
            let ring = scale(16, dpi);
            let ring_gap = scale(5, dpi);
            let metric_gap = scale(8, dpi);
            let divider = scale(1, dpi).max(1);
            let width = match &model.content {
                DisplayContent::Metrics(metrics) => {
                    let first = Self::measure_metric_text_width(
                        dc,
                        self.label_font,
                        self.value_font,
                        &metrics[0],
                    );
                    let second = Self::measure_metric_text_width(
                        dc,
                        self.label_font,
                        self.value_font,
                        &metrics[1],
                    );
                    padding * 2
                        + ring
                        + ring_gap
                        + first
                        + metric_gap
                        + divider
                        + metric_gap
                        + ring
                        + ring_gap
                        + second
                }
                DisplayContent::Status { text, .. } => {
                    padding * 2 + Self::measure_text_width_with_font(dc, self.value_font, text)
                }
            };
            let _ = ReleaseDC(Some(self.hwnd), dc);
            width
        }
    }

    fn refresh_taskbar_color(&mut self) {
        let fallback = colorref(0x1c, 0x1c, 0x1c);
        self.sampled_taskbar_color = fallback;
        unsafe {
            let Some((taskbar, tray_rect)) = taskbar_rect() else {
                return;
            };
            let Ok(notify) =
                FindWindowExW(Some(taskbar), None, w!("TrayNotifyWnd"), PCWSTR::null())
            else {
                return;
            };
            let mut notify_rect = RECT::default();
            if GetWindowRect(notify, &mut notify_rect).is_err() {
                return;
            }
            let x = (notify_rect.left - 4).max(tray_rect.left + 2);
            let y = (tray_rect.top + tray_rect.bottom) / 2;
            let mut own_rect = RECT::default();
            if GetWindowRect(self.hwnd, &mut own_rect).is_ok()
                && x >= own_rect.left
                && x < own_rect.right
                && y >= own_rect.top
                && y < own_rect.bottom
            {
                return;
            }
            self.sampled_taskbar_color = sample_screen_color(x, y, fallback);
        }
    }

    fn background_color(&self) -> COLORREF {
        if !self.config.background_color.eq_ignore_ascii_case("auto") {
            if let Some(color) = parse_color(&self.config.background_color) {
                return color;
            }
        }
        self.sampled_taskbar_color
    }

    fn desired_rect(&mut self) -> Option<(i32, i32, i32, i32)> {
        let model = self.build_display_model();
        let measured_width = self.measure_display_width(&model);
        let dpi = self.dpi();
        let width = measured_width.clamp(scale(136, dpi), scale(310, dpi));

        unsafe {
            let (taskbar, tray_rect) = taskbar_rect()?;
            let mut notify_rect = RECT {
                left: tray_rect.right,
                top: tray_rect.top,
                right: tray_rect.right,
                bottom: tray_rect.bottom,
            };
            if let Ok(notify) =
                FindWindowExW(Some(taskbar), None, w!("TrayNotifyWnd"), PCWSTR::null())
            {
                let _ = GetWindowRect(notify, &mut notify_rect);
            }

            let tray_width = tray_rect.right - tray_rect.left;
            let tray_height = tray_rect.bottom - tray_rect.top;
            let horizontal = tray_width >= tray_height;
            let gap = scale(2, dpi);
            let offset_x = scale(self.config.offset_x, dpi);
            let offset_y = scale(self.config.offset_y, dpi);

            if horizontal {
                let height = scale(34, dpi)
                    .min((tray_height - scale(6, dpi)).max(scale(26, dpi)))
                    .max(scale(28, dpi));
                let x = notify_rect.left - width - gap + offset_x;
                let y = tray_rect.top + ((tray_height - height) / 2).max(0) + offset_y;
                Some((x, y, width, height))
            } else {
                let height = scale(34, dpi);
                let x = tray_rect.left + offset_x;
                let y = notify_rect.top - height - gap + offset_y;
                Some((x, y, width.min(tray_width), height))
            }
        }
    }

    fn update_position(&mut self, force: bool) {
        if self.fullscreen {
            return;
        }
        let Some((x, y, width, height)) = self.desired_rect() else {
            return;
        };
        let rect = (x, y, width, height);
        if force || self.last_rect != Some(rect) {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
            }
            self.last_rect = Some(rect);
            self.invalidate();
        }
    }

    fn ensure_topmost(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn set_widget_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
        }
        self.visible = visible;
    }

    fn invalidate(&mut self) {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn invalidate_if_changed(&mut self) {
        let model = self.build_display_model();
        if model.signature != self.last_signature {
            self.last_signature = model.signature;
            self.update_position(false);
            self.invalidate();
        }
    }

    fn start_refresh(&mut self, manual: bool) {
        if self.fetch_in_flight.swap(true, Ordering::SeqCst) {
            return;
        }

        {
            let mut state = self.shared.lock().expect("shared usage state poisoned");
            state.loading = true;
            state.error = None;
            state.revision += 1;
        }

        if manual {
            self.next_poll_at =
                Instant::now() + Duration::from_secs(self.config.poll_interval_seconds);
        }

        self.cancel_fetch.store(false, Ordering::SeqCst);
        let shared = Arc::clone(&self.shared);
        let in_flight = Arc::clone(&self.fetch_in_flight);
        let cancel_fetch = Arc::clone(&self.cancel_fetch);
        let hwnd_raw = self.hwnd.0 as usize;
        let mock = self.mock;
        let mock_scenario = self.mock_scenario;
        let timeout = self.config.query_timeout_seconds;
        let debug_logging = self.config.debug_logging;
        let log_path = self.log_path.clone();

        thread::spawn(move || {
            let result = if mock {
                thread::sleep(Duration::from_millis(140));
                Ok((mock_snapshot(mock_scenario), String::new()))
            } else {
                fetch_live(timeout, Some(cancel_fetch))
            };

            match result {
                Ok((snapshot, _raw)) => {
                    let mut state = shared.lock().expect("shared usage state poisoned");
                    state.snapshot = Some(snapshot);
                    state.error = None;
                    state.loading = false;
                    state.revision += 1;
                }
                Err(error) => {
                    let cancelled = error.starts_with("agy usage query cancelled");
                    if debug_logging && !cancelled {
                        append_usage_debug_log(&log_path, "usage refresh failed", &error);
                    }
                    let concise_error = error
                        .lines()
                        .next()
                        .unwrap_or("usage refresh failed")
                        .chars()
                        .take(160)
                        .collect::<String>();
                    let mut state = shared.lock().expect("shared usage state poisoned");
                    state.error = if cancelled { None } else { Some(concise_error) };
                    state.loading = false;
                    state.revision += 1;
                }
            }

            in_flight.store(false, Ordering::SeqCst);
            let hwnd = HWND(hwnd_raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_USAGE_UPDATED, WPARAM(0), LPARAM(0));
            }
        });

        self.next_poll_at = Instant::now() + Duration::from_secs(self.config.poll_interval_seconds);
        self.invalidate_if_changed();
    }

    fn on_timer(&mut self) {
        let fullscreen = self.config.hide_in_fullscreen && is_fullscreen_app_active(self.hwnd);
        if fullscreen != self.fullscreen {
            self.fullscreen = fullscreen;
            self.set_widget_visible(!fullscreen);
            if fullscreen {
                self.cancel_fetch.store(true, Ordering::SeqCst);
                self.next_poll_at = Instant::now() + Duration::from_secs(1);
            }
        }

        if !fullscreen {
            self.update_position(false);
            self.ensure_topmost();
            if Instant::now() >= self.next_poll_at {
                let should_poll = self.mock
                    || self.config.always_poll
                    || is_process_running(&self.config.antigravity_process_names);
                if should_poll {
                    self.start_refresh(false);
                } else {
                    self.next_poll_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }

        self.invalidate_if_changed();
    }

    fn on_usage_updated(&mut self) {
        self.update_position(false);
        self.invalidate_if_changed();
    }

    fn save_config(&self) {
        if let Err(error) = save_config(&self.config_path, &self.config) {
            append_usage_debug_log(&self.log_path, "config save failed", &error);
        }
    }

    fn toggle_group(&mut self) {
        self.config.active_group = self.config.active_group.other();
        self.save_config();
        self.last_signature.clear();
        self.update_position(true);
        self.invalidate_if_changed();
    }

    fn adjust_offset(&mut self, dx: i32, dy: i32) {
        self.config.offset_x = (self.config.offset_x + dx).clamp(-500, 500);
        self.config.offset_y = (self.config.offset_y + dy).clamp(-100, 100);
        self.save_config();
        self.update_position(true);
    }

    fn reset_offset(&mut self) {
        self.config.offset_x = 0;
        self.config.offset_y = 0;
        self.save_config();
        self.update_position(true);
    }

    fn show_message(&self, text: &str) {
        let wide_text = wide(text);
        unsafe {
            let _ = MessageBoxW(
                Some(self.hwnd),
                PCWSTR::from_raw(wide_text.as_ptr()),
                w!("Antigravity Usage"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }

    fn open_config(&self) {
        let path = wide(&self.config_path.to_string_lossy());
        unsafe {
            let result = ShellExecuteW(
                None,
                w!("open"),
                PCWSTR::from_raw(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
            if (result.0 as usize) <= 32 {
                self.show_message("Could not open config.json");
            }
        }
    }

    fn handle_command(&mut self, command: u32) {
        match command {
            MENU_SWITCH => self.toggle_group(),
            MENU_REFRESH => self.start_refresh(true),
            MENU_OFFSET_X_MINUS => self.adjust_offset(-1, 0),
            MENU_OFFSET_X_PLUS => self.adjust_offset(1, 0),
            MENU_OFFSET_Y_MINUS => self.adjust_offset(0, -1),
            MENU_OFFSET_Y_PLUS => self.adjust_offset(0, 1),
            MENU_OFFSET_RESET => self.reset_offset(),
            MENU_STARTUP => {
                let enable = !start_with_windows_enabled();
                if let Err(error) = set_start_with_windows(enable) {
                    self.show_message(&error);
                }
            }
            MENU_OPEN_CONFIG => self.open_config(),
            MENU_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    fn show_context_menu(&mut self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let Ok(offset_menu) = CreatePopupMenu() else {
                let _ = DestroyMenu(menu);
                return;
            };

            let switch_text = format!(
                "Switch to {}",
                self.config.active_group.other().menu_label()
            );
            append_menu_item(menu, MF_STRING, MENU_SWITCH as usize, &switch_text);
            append_menu_item(menu, MF_STRING, MENU_REFRESH as usize, "Refresh Now");

            append_menu_item(
                offset_menu,
                MF_STRING,
                MENU_OFFSET_X_MINUS as usize,
                "Move 1 px left",
            );
            append_menu_item(
                offset_menu,
                MF_STRING,
                MENU_OFFSET_X_PLUS as usize,
                "Move 1 px right",
            );
            append_menu_item(
                offset_menu,
                MF_STRING,
                MENU_OFFSET_Y_MINUS as usize,
                "Move 1 px up",
            );
            append_menu_item(
                offset_menu,
                MF_STRING,
                MENU_OFFSET_Y_PLUS as usize,
                "Move 1 px down",
            );
            append_menu_item(offset_menu, MF_SEPARATOR, 0, "");
            append_menu_item(
                offset_menu,
                MF_STRING,
                MENU_OFFSET_RESET as usize,
                "Reset offset",
            );
            append_menu_popup(menu, offset_menu, "Offset X / Y");

            let startup_flags = if start_with_windows_enabled() {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            append_menu_item(
                menu,
                startup_flags,
                MENU_STARTUP as usize,
                "Start with Windows",
            );
            append_menu_item(menu, MF_SEPARATOR, 0, "");
            append_menu_item(
                menu,
                MF_STRING,
                MENU_OPEN_CONFIG as usize,
                "Open config.json",
            );
            append_menu_item(menu, MF_STRING, MENU_EXIT as usize, "Exit");

            let mut point = windows::Win32::Foundation::POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(self.hwnd);
            let command =
                TrackPopupMenuEx(menu, TPM_RETURNCMD.0, point.x, point.y, self.hwnd, None);
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            if command.0 > 0 {
                self.handle_command(command.0 as u32);
            }
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        self.ensure_font();
        let model = self.build_display_model();
        let dpi = self.dpi();
        let background = self.background_color();
        let pill_base = colorref(0x18, 0x18, 0x1e);

        unsafe {
            let mut paint_struct = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint_struct);
            if hdc.0.is_null() {
                return;
            }

            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_err() {
                let _ = EndPaint(hwnd, &paint_struct);
                return;
            }
            let width = client.right - client.left;
            let height = client.bottom - client.top;
            if width <= 0 || height <= 0 {
                let _ = EndPaint(hwnd, &paint_struct);
                return;
            }

            let memory_dc = CreateCompatibleDC(Some(hdc));
            let bitmap = CreateCompatibleBitmap(hdc, width, height);
            let old_bitmap = SelectObject(memory_dc, HGDIOBJ(bitmap.0));

            fill_rect_solid(
                memory_dc,
                RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                background,
            );

            let padding = scale(9, dpi);
            let ring_diameter = scale(16, dpi).max(14);
            let ring_gap = scale(5, dpi);
            let metric_gap = scale(8, dpi);
            let ring_y = ((height - ring_diameter) / 2).max(scale(4, dpi));
            let label_line = scale(12, dpi);
            let value_line = scale(12, dpi);
            let line_gap = scale(1, dpi).max(1);
            let text_block = label_line + line_gap + value_line;
            let label_y = ((height - text_block) / 2).max(scale(3, dpi));
            let value_y = label_y + label_line + line_gap;

            let mut layouts = Vec::new();
            let mut divider_x = 0;
            if let DisplayContent::Metrics(metrics) = &model.content {
                let mut x = padding;
                for (index, metric) in metrics.iter().enumerate() {
                    let text_width = Self::measure_metric_text_width(
                        memory_dc,
                        self.label_font,
                        self.value_font,
                        metric,
                    );
                    layouts.push((x, x + ring_diameter + ring_gap, text_width));
                    x += ring_diameter + ring_gap + text_width;
                    if index == 0 {
                        x += metric_gap;
                        divider_x = x;
                        x += scale(1, dpi).max(1) + metric_gap;
                    }
                }
            }

            let mut graphics = std::ptr::null_mut::<GpGraphics>();
            if GdipCreateFromHDC(memory_dc, &mut graphics) == GdiplusOk && !graphics.is_null() {
                let _ = GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                draw_capsule_shape(graphics, width, height, model.loading);

                if let DisplayContent::Metrics(metrics) = &model.content {
                    for (metric, layout) in metrics.iter().zip(layouts.iter()) {
                        let ring_color = effective_display_color(
                            percent_color(metric.fraction),
                            pill_base,
                            model.loading,
                        );
                        draw_progress_ring(
                            graphics,
                            layout.0,
                            ring_y,
                            ring_diameter,
                            metric.fraction,
                            ring_color,
                            dpi,
                        );
                    }

                    if divider_x > 0 {
                        draw_divider_line(
                            graphics,
                            divider_x,
                            scale(7, dpi),
                            height - scale(7, dpi),
                        );
                    }
                }

                let _ = GdipDeleteGraphics(graphics);
            }

            let _ = SetBkMode(memory_dc, TRANSPARENT);
            match &model.content {
                DisplayContent::Metrics(metrics) => {
                    for (metric, layout) in metrics.iter().zip(layouts.iter()) {
                        let text_x = layout.1;
                        let label_color = effective_display_color(
                            colorref(0xe5, 0xe7, 0xeb),
                            pill_base,
                            model.loading,
                        );
                        let value_color = effective_display_color(
                            percent_color(metric.fraction),
                            pill_base,
                            model.loading,
                        );
                        let countdown_color = effective_display_color(
                            colorref(0x9c, 0xa3, 0xaf),
                            pill_base,
                            model.loading,
                        );
                        draw_text_with_font(
                            memory_dc,
                            self.label_font,
                            &metric.label,
                            text_x,
                            label_y,
                            label_color,
                        );
                        let percent_width = draw_text_with_font(
                            memory_dc,
                            self.value_font,
                            &metric.percent_text,
                            text_x,
                            value_y,
                            value_color,
                        );
                        let countdown = format!(" {}", metric.countdown_text);
                        draw_text_with_font(
                            memory_dc,
                            self.value_font,
                            &countdown,
                            text_x + percent_width,
                            value_y,
                            countdown_color,
                        );
                    }
                }
                DisplayContent::Status { text, error } => {
                    let text_width =
                        Self::measure_text_width_with_font(memory_dc, self.value_font, text);
                    let color = if *error {
                        colorref(0xf8, 0x71, 0x71)
                    } else {
                        colorref(0x9c, 0xa3, 0xaf)
                    };
                    let color = effective_display_color(color, pill_base, model.loading);
                    let x = ((width - text_width) / 2).max(padding);
                    let y = ((height - value_line) / 2).max(scale(4, dpi));
                    draw_text_with_font(memory_dc, self.value_font, text, x, y, color);
                }
            }

            let _ = BitBlt(hdc, 0, 0, width, height, Some(memory_dc), 0, 0, SRCCOPY);
            let _ = SelectObject(memory_dc, old_bitmap);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory_dc);
            let _ = EndPaint(hwnd, &paint_struct);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            if !self.label_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.label_font.0));
            }
            if !self.value_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.value_font.0));
            }
        }
    }
}

fn append_menu_item(
    menu: HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let wide_text = wide(text);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR::from_raw(wide_text.as_ptr()));
    }
}

fn append_menu_popup(menu: HMENU, submenu: HMENU, text: &str) {
    let wide_text = wide(text);
    unsafe {
        let _ = AppendMenuW(
            menu,
            MF_POPUP,
            submenu.0 as usize,
            PCWSTR::from_raw(wide_text.as_ptr()),
        );
    }
}

fn fill_rect_solid(hdc: HDC, rect: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &rect, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn argb(alpha: u8, red: u8, green: u8, blue: u8) -> u32 {
    ((alpha as u32) << 24) | ((red as u32) << 16) | ((green as u32) << 8) | blue as u32
}

fn colorref_argb(color: COLORREF, alpha: u8) -> u32 {
    argb(
        alpha,
        channel(color, 0),
        channel(color, 8),
        channel(color, 16),
    )
}

fn effective_display_color(color: COLORREF, pill_base: COLORREF, loading: bool) -> COLORREF {
    if loading {
        blend(color, pill_base, 0.56)
    } else {
        color
    }
}

unsafe fn create_capsule_path(x: f32, y: f32, width: f32, height: f32) -> *mut GpPath {
    let mut path = std::ptr::null_mut::<GpPath>();
    unsafe {
        if GdipCreatePath(FillModeAlternate, &mut path) != GdiplusOk || path.is_null() {
            return std::ptr::null_mut();
        }
        let diameter = height;
        let right = x + width;
        let bottom = y + height;
        let _ = GdipAddPathArc(path, x, y, diameter, diameter, 180.0, 90.0);
        let _ = GdipAddPathArc(path, right - diameter, y, diameter, diameter, 270.0, 90.0);
        let _ = GdipAddPathArc(
            path,
            right - diameter,
            bottom - diameter,
            diameter,
            diameter,
            0.0,
            90.0,
        );
        let _ = GdipAddPathArc(path, x, bottom - diameter, diameter, diameter, 90.0, 90.0);
        let _ = GdipClosePathFigure(path);
    }
    path
}

unsafe fn create_gdip_pen(color: u32, width: f32) -> *mut GpPen {
    let mut pen = std::ptr::null_mut::<GpPen>();
    unsafe {
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) != GdiplusOk {
            return std::ptr::null_mut();
        }
    }
    pen
}

unsafe fn draw_capsule_shape(graphics: *mut GpGraphics, width: i32, height: i32, loading: bool) {
    unsafe {
        let path = create_capsule_path(
            0.5,
            0.5,
            (width - 1).max(1) as f32,
            (height - 1).max(1) as f32,
        );
        if path.is_null() {
            return;
        }

        let fill_alpha = if loading { 138 } else { 166 };
        let mut brush = std::ptr::null_mut();
        if GdipCreateSolidFill(argb(fill_alpha, 20, 20, 24), &mut brush) == GdiplusOk
            && !brush.is_null()
        {
            let _ = GdipFillPath(graphics, brush as *mut GpBrush, path);
            let _ = GdipDeleteBrush(brush as *mut GpBrush);
        }

        let border = create_gdip_pen(argb(30, 255, 255, 255), 1.0);
        if !border.is_null() {
            let _ = GdipDrawPath(graphics, border, path);
            let _ = GdipDeletePen(border);
        }
        let _ = GdipDeletePath(path);
    }
}

unsafe fn draw_progress_ring(
    graphics: *mut GpGraphics,
    x: i32,
    y: i32,
    diameter: i32,
    fraction: f64,
    color: COLORREF,
    dpi: u32,
) {
    unsafe {
        let pen_width = (scale(2, dpi) as f32).max(2.0);
        let inset = pen_width / 2.0 + 0.25;
        let ring_size = diameter as f32 - inset * 2.0;
        if ring_size <= 1.0 {
            return;
        }
        let rx = x as f32 + inset;
        let ry = y as f32 + inset;

        let track = create_gdip_pen(argb(215, 45, 45, 48), pen_width);
        if !track.is_null() {
            let _ = GdipDrawEllipse(graphics, track, rx, ry, ring_size, ring_size);
            let _ = GdipDeletePen(track);
        }

        let clamped = fraction.clamp(0.0, 1.0);
        if clamped > 0.002 {
            let progress = create_gdip_pen(colorref_argb(color, 255), pen_width);
            if !progress.is_null() {
                let _ = GdipSetPenStartCap(progress, LineCapRound);
                let _ = GdipSetPenEndCap(progress, LineCapRound);
                let sweep = (clamped * 360.0).min(359.95) as f32;
                let _ = GdipDrawArc(
                    graphics, progress, rx, ry, ring_size, ring_size, -90.0, sweep,
                );
                let _ = GdipDeletePen(progress);
            }
        }
    }
}

unsafe fn draw_divider_line(graphics: *mut GpGraphics, x: i32, y1: i32, y2: i32) {
    unsafe {
        let pen = create_gdip_pen(argb(24, 255, 255, 255), 1.0);
        if !pen.is_null() {
            let x = x as f32 + 0.5;
            let _ = GdipDrawLine(graphics, pen, x, y1 as f32, x, y2 as f32);
            let _ = GdipDeletePen(pen);
        }
    }
}

unsafe fn draw_text_with_font(
    hdc: HDC,
    font: HFONT,
    text: &str,
    x: i32,
    y: i32,
    color: COLORREF,
) -> i32 {
    if text.is_empty() || font.0.is_null() {
        return 0;
    }
    unsafe {
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = SetTextColor(hdc, color);
        let wide_text = wide(text);
        let text_len = wide_text.len().saturating_sub(1) as u32;
        let _ = ExtTextOutW(
            hdc,
            x,
            y,
            ETO_OPTIONS(0),
            None,
            PCWSTR::from_raw(wide_text.as_ptr()),
            text_len,
            None,
        );
        let raw_text: Vec<u16> = text.encode_utf16().collect();
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &raw_text, &mut size);
        let _ = SelectObject(hdc, old_font);
        size.cx
    }
}

fn percent_color(fraction: f64) -> COLORREF {
    if fraction > 0.50 {
        colorref(0x4a, 0xde, 0x80)
    } else if fraction >= 0.20 {
        colorref(0xfa, 0xcc, 0x15)
    } else {
        colorref(0xf8, 0x71, 0x71)
    }
}

fn channel(color: COLORREF, shift: u32) -> u8 {
    ((color.0 >> shift) & 0xff) as u8
}

fn blend(color: COLORREF, background: COLORREF, amount: f64) -> COLORREF {
    let amount = amount.clamp(0.0, 1.0);
    let blend_channel = |shift: u32| -> u8 {
        let foreground = channel(color, shift) as f64;
        let back = channel(background, shift) as f64;
        (foreground * amount + back * (1.0 - amount)).round() as u8
    };
    colorref(blend_channel(0), blend_channel(8), blend_channel(16))
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        unsafe {
            let create_struct = lparam.0 as *const CREATESTRUCTW;
            if !create_struct.is_null() {
                let app_ptr = (*create_struct).lpCreateParams as *mut App;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
                if !app_ptr.is_null() {
                    (*app_ptr).hwnd = hwnd;
                }
            }
        }
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    let app_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut App;
    if app_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let app = unsafe { &mut *app_ptr };

    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            app.on_timer();
            LRESULT(0)
        }
        WM_APP_USAGE_UPDATED => {
            app.on_usage_updated();
            LRESULT(0)
        }
        WM_PAINT => {
            app.paint(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if app.suppress_next_left_up {
                app.suppress_next_left_up = false;
            } else {
                app.toggle_group();
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            app.suppress_next_left_up = true;
            app.start_refresh(true);
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            app.start_refresh(true);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            app.show_context_menu();
            LRESULT(0)
        }
        WM_COMMAND => {
            app.handle_command((wparam.0 & 0xffff) as u32);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            app.font_dpi = 0;
            app.last_rect = None;
            app.refresh_taskbar_color();
            app.update_position(true);
            app.invalidate_if_changed();
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(app_ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

struct GdiPlusGuard(usize);

impl Drop for GdiPlusGuard {
    fn drop(&mut self) {
        unsafe {
            GdiplusShutdown(self.0);
        }
    }
}

fn start_gdiplus() -> Result<GdiPlusGuard, String> {
    let mut token = 0_usize;
    let mut input = GdiplusStartupInput::default();
    input.GdiplusVersion = 1;
    input.SuppressBackgroundThread = true.into();
    input.SuppressExternalCodecs = true.into();
    let mut output = GdiplusStartupOutput::default();
    let status = unsafe { GdiplusStartup(&mut token, &input, &mut output) };
    if status == GdiplusOk {
        Ok(GdiPlusGuard(token))
    } else {
        Err(format!("GdiplusStartup failed with status {}", status.0))
    }
}

struct MutexGuardHandle(windows::Win32::Foundation::HANDLE);

impl Drop for MutexGuardHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn run(options: RunOptions) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mutex = try_acquire_single_instance()?;
    let _mutex_guard = MutexGuardHandle(mutex);
    let _gdiplus_guard = start_gdiplus().ok();

    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())
            .map_err(|error| format!("GetModuleHandleW failed: {error}"))?;
        let hinstance = windows::Win32::Foundation::HINSTANCE(module.0);
        let class_name = w!("AntigravityTaskbarUsageWidget");
        let cursor: HCURSOR =
            LoadCursorW(None, IDC_ARROW).map_err(|error| format!("LoadCursorW failed: {error}"))?;

        let window_class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: windows::Win32::UI::WindowsAndMessaging::HICON::default(),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: class_name,
        };

        if RegisterClassW(&window_class) == 0 {
            return Err("RegisterClassW failed".to_string());
        }

        let app = Box::new(App::new(options));
        let app_ptr = Box::into_raw(app);
        let hwnd_result = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class_name,
            w!("Antigravity Usage"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinstance),
            Some(app_ptr as *const c_void),
        );

        let hwnd = match hwnd_result {
            Ok(hwnd) => hwnd,
            Err(error) => {
                drop(Box::from_raw(app_ptr));
                return Err(format!("CreateWindowExW failed: {error}"));
            }
        };

        let app = &mut *app_ptr;
        app.hwnd = hwnd;
        app.refresh_taskbar_color();
        app.ensure_font();
        app.set_widget_visible(true);
        app.update_position(true);
        app.invalidate_if_changed();

        if SetTimer(Some(hwnd), TIMER_ID, TIMER_MS, None) == 0 {
            let _ = DestroyWindow(hwnd);
            return Err("SetTimer failed".to_string());
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            let _ = DispatchMessageW(&message);
        }
    }

    Ok(())
}
